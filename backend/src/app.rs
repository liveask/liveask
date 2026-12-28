use async_trait::async_trait;
use axum::extract::ws::{CloseFrame, Message, WebSocket, close_code::RESTART};
use shared::{
    AddEvent, Color, ContextValidation, EventInfo, EventResponseFlags, EventState, EventTags,
    EventTokens, EventUpgradeResponse, GetEventResponse, ModEvent, ModInfo, ModQuestion,
    PasswordValidation, PaymentCapture, QuestionItem, States, SubscriptionResponse,
    SubscriptionUrlResponse, TagValidation,
};
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{RwLock, Semaphore, mpsc},
    task,
    time::{sleep, timeout},
};
use tracing::instrument;
use ulid::Ulid;

use crate::{
    bail, env,
    error::{InternalError, Result},
    eventsdb::{ApiEventInfo, EventEntry, EventsDB, PremiumOrder},
    mail::MailConfig,
    payment::{Payment, PaymentError},
    pubsub::{PubSubPublish, PubSubReceiver},
    rate_limit::RateLimiter,
    tracking::{EditEvent, Tracking},
    utils::{email_fingerprint, timestamp_now},
    viewers::Viewers,
};

pub type SharedApp = Arc<App>;

enum Notification {
    Event,
    Question(i64),
    Viewers(i64),
}

#[derive(Clone)]
pub struct App {
    eventsdb: Arc<dyn EventsDB>,
    //TODO: order subscriber based on topic name into Concurrent Hashmap
    channels: Arc<RwLock<HashMap<usize, (String, OutBoundChannel)>>>,
    shutdown: Arc<AtomicBool>,
    pubsub_publish: Arc<dyn PubSubPublish>,
    viewers: Arc<dyn Viewers>,
    rate_limiter: Arc<dyn RateLimiter>,
    recover_slots: Arc<Semaphore>,
    payment: Arc<Payment>,
    tracking: Tracking,
    base_url: String,
    ezlime_key: Option<String>,
    mail_config: MailConfig,
}

static NEXT_USER_ID: AtomicUsize = AtomicUsize::new(1);

const RECOVER_LIMIT_IP: i64 = 10;
const RECOVER_WINDOW_IP: usize = 60 * 60;
const RECOVER_LIMIT_EMAIL: i64 = 3;
const RECOVER_WINDOW_EMAIL: usize = 60 * 60 * 24;
const RECOVER_MAX_TASKS: usize = 32;
const RECOVER_TIMEOUT: Duration = Duration::from_secs(30);

type OutBoundChannel =
    mpsc::UnboundedSender<std::result::Result<axum::extract::ws::Message, axum::Error>>;

impl App {
    pub fn new(
        eventsdb: Arc<dyn EventsDB>,
        pubsub_publish: Arc<dyn PubSubPublish>,
        viewers: Arc<dyn Viewers>,
        rate_limiter: Arc<dyn RateLimiter>,
        payment: Arc<Payment>,
        tracking: Tracking,
        base_url: String,
    ) -> Self {
        let mail_config = MailConfig::new();

        Self {
            eventsdb,
            pubsub_publish,
            channels: Arc::default(),
            base_url,
            ezlime_key: Self::ezlime_key(),
            mail_config,
            payment,
            viewers,
            rate_limiter,
            recover_slots: Arc::new(Semaphore::new(RECOVER_MAX_TASKS)),
            tracking,
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    fn ezlime_key() -> Option<String> {
        let key = std::env::var(env::ENV_WEEME_KEY).ok();

        if key.clone().unwrap_or_default().trim().is_empty() {
            tracing::warn!("no url shorten token set");
        } else {
            tracing::info!(
                "link shortener token set (len: {})",
                key.clone().unwrap_or_default().trim().len()
            );
        }

        key
    }

    #[instrument(skip(self))]
    pub async fn shutdown(&self) -> Result<()> {
        tracing::info!("shutting down..");

        self.shutdown.store(true, Ordering::Relaxed);

        // Proactively close every client: a backgrounded tab won't send a message to trip
        // the in-loop close, so waiting for the socket to speak first can hang until SIGKILL.
        self.close_all_connections().await;

        // Bounded drain: let the close handshakes land, but don't block the ECS grace
        // window forever on a client that never finishes closing.
        let drain = async {
            loop {
                let count = self.channels.read().await.len();

                if count == 0 {
                    break;
                }

                tracing::info!("shutting down: {count} ws connections remain");

                sleep(Duration::from_secs(1)).await;
            }
        };

        if timeout(Duration::from_secs(20), drain).await.is_err() {
            let remaining = self.channels.read().await.len();
            tracing::warn!("shutdown drain timed out; {remaining} ws connections still open");
        }

        tracing::info!("shutting down.. done");

        Ok(())
    }

    /// Send a RESTART close frame to every open WS connection (mirrors `notify`'s fan-out).
    async fn close_all_connections(&self) {
        let msg = Message::Close(Some(CloseFrame {
            code: RESTART,
            reason: "server shutdown".into(),
        }));

        let channels = self.channels.read().await;
        for (user_id, (_id, c)) in channels.iter() {
            if let Err(e) = c.send(Ok(msg.clone())) {
                tracing::error!("shutdown close send err [{user_id}]: {e}");
            }
        }
    }

    #[instrument(skip(self))]
    async fn shorten_url(&self, url: &str) -> String {
        if let Some(ezlime_key) = &self.ezlime_key
            && !ezlime_key.trim().is_empty()
        {
            let now = Instant::now();

            let ezlime = ezlime_rs::EzlimeApi::new(ezlime_key.clone());

            match ezlime.create_short_url(url).await {
                Ok(shortened_url) => {
                    tracing::info!(
                        "short url: '{}' (in {}ms)",
                        shortened_url,
                        now.elapsed().as_millis()
                    );
                    return shortened_url;
                }
                Err(e) => {
                    tracing::error!("failed to create short url: {}", e);
                }
            }
        } else {
            tracing::info!("no weeme key");
        }

        url.to_owned()
    }

    #[instrument(skip(self, request))]
    pub async fn create_event(&self, request: AddEvent) -> Result<EventInfo> {
        let validation = shared::CreateEventValidation::default().check(
            &request.data.name,
            &request.data.description,
            request.moderator_email.clone().unwrap_or_default().as_str(),
        );

        if validation.has_any() {
            return Err(InternalError::MetaValidation(shared::EditMetaData {
                title: request.data.name.clone(),
                description: request.data.description.clone(),
            }));
        }

        let premium_id = if let Some(customer) = request.customer {
            tracing::info!("customer supplied: {}", customer);
            Some(PremiumOrder::StripeSubscriptionId(
                self.payment.verify_customer(customer.as_str()).await?,
            ))
        } else {
            None
        };

        let now = timestamp_now();

        let request_mod_mail = request.moderator_email.clone();

        let public_token = Ulid::new().to_string();
        let mod_token = Ulid::new().to_string();

        let mut e = ApiEventInfo {
            create_time_unix: now,
            delete_time_unix: 0,
            last_edit_unix: now,
            deleted: false,
            premium_id,
            password: shared::EventPassword::Disabled,
            questions: Vec::new(),
            do_screening: false,
            state: EventState {
                state: States::Open,
            },
            data: request.data,
            tokens: EventTokens {
                public_token: public_token.clone(),
                moderator_token: Some(mod_token.clone()),
            },
            context: Vec::new(),
            tags: EventTags::default(),
        };

        let url = format!("{}/event/{}", self.base_url, e.tokens.public_token);

        //Note: only use shortener outside of e2e tests
        if !request.test {
            e.data.short_url = self.shorten_url(&url).await;
        }
        e.data.long_url = Some(url.clone());

        let result = e.clone();

        self.eventsdb
            .put(EventEntry::new(e, request.test.then_some(now + 60)))
            .await?;

        if let Some(mail) = request_mod_mail.as_ref() {
            self.send_mail(
                public_token,
                mail.clone(),
                result.data.name.clone(),
                // spam filters distrust shortened links
                url.clone(),
                self.mod_link(&result.tokens),
            );
        }

        if !request.test {
            self.tracking
                .track_event_create(
                    result.tokens.public_token.clone(),
                    url,
                    result.data.name.clone(),
                )
                .await?;
        }

        Ok(result.into())
    }

    fn mod_link(&self, tokens: &EventTokens) -> String {
        let mod_token = tokens
            .moderator_token
            .as_ref()
            .map_or_else(String::new, std::clone::Clone::clone);

        format!(
            "{}/eventmod/{}/{mod_token}",
            self.base_url, tokens.public_token,
        )
    }

    #[instrument(skip(self))]
    pub async fn check_event_password(&self, id: String, password: &str) -> Result<bool> {
        tracing::info!("check_event_password");

        let mut validation = PasswordValidation::default();
        validation.check(password);
        if validation.has_any() {
            return Err(InternalError::PasswordValidation(validation));
        }

        let e = self.eventsdb.get(&id).await?.event;

        if e.deleted {
            return Err(InternalError::AccessingDeletedEvent(id));
        }

        Ok(e.password.matches(&Some(password.to_string())))
    }

    #[instrument(skip(self))]
    pub async fn get_event(
        &self,
        id: String,
        secret: Option<String>,
        admin: bool,
        pwd_grant: Option<String>,
    ) -> Result<GetEventResponse> {
        tracing::info!("get_event");

        let mut e = self.eventsdb.get(&id).await?.event;

        if let Some(secret) = &secret {
            // fail closed: a provided secret must match a present token (a `None` token rejects).
            if e.tokens.moderator_token.as_deref() != Some(secret.as_str()) {
                return Err(InternalError::WrongModeratorToken(id));
            }
        }

        let is_mod = secret.is_some();

        if e.deleted && !admin {
            return Ok(GetEventResponse::deleted(id));
        }

        let mod_info = is_mod.then(|| ModInfo {
            pwd: e.password.clone(),
            private_token: e.tokens.moderator_token.clone().unwrap_or_default(),
        });

        if !is_mod && !admin {
            //TODO: can be NONE?
            e.tokens.moderator_token = Some(String::new());

            e.questions = e
                .questions
                .into_iter()
                .filter(|q| !q.hidden && !q.screening)
                .collect::<Vec<_>>();
        }

        let time_out_masked = if admin { false } else { e.adapt_if_timedout() };

        // a pwd grant unlocks only while its fingerprint still matches the current password,
        // so rotating the password re-locks outstanding grants.
        let unlocked = matches!(
            &e.password,
            shared::EventPassword::Enabled(pwd)
                if pwd_grant.as_deref() == Some(crate::utils::pwd_fingerprint(pwd).as_str())
        );

        let pwd_masked = if (e.password.is_enabled() && !unlocked) && !admin && !is_mod {
            e.mask_data();
            true
        } else {
            false
        };

        let timed_out = e.is_timed_out_and_free();
        let viewers = if admin || e.premium() {
            self.viewers.count(&id).await
        } else {
            0
        };

        let masked = time_out_masked || pwd_masked;

        let mut flags = EventResponseFlags::empty();

        flags.set(EventResponseFlags::TIMED_OUT, timed_out);
        flags.set(EventResponseFlags::WRONG_PASSWORD, pwd_masked);

        Ok(GetEventResponse {
            info: e.into(),
            admin,
            viewers,
            flags,
            masked,
            mod_info,
        })
    }

    pub async fn get_question(
        &self,
        id: String,
        secret: Option<String>,
        question_id: i64,
    ) -> Result<QuestionItem> {
        let e = self.eventsdb.get(&id).await?.event;

        if e.deleted {
            return Err(InternalError::AccessingDeletedEvent(id));
        }

        // A provided-but-wrong moderator token is rejected (matches get_event / delete_event);
        // only a correct secret counts as a moderator and may see hidden/screening questions.
        if let Some(secret) = &secret {
            // fail closed: a provided secret must match a present token (a `None` token rejects).
            if e.tokens.moderator_token.as_deref() != Some(secret.as_str()) {
                return Err(InternalError::WrongModeratorToken(id));
            }
        }

        let is_mod = secret.is_some();

        let q = e
            .questions
            .iter()
            .find(|q| q.id == question_id)
            .ok_or_else(|| InternalError::General("q not found".into()))?
            .clone();

        if (q.screening || q.hidden) && !is_mod {
            bail!("q not found")
        }

        Ok(q)
    }

    pub async fn mod_edit_question(
        &self,
        id: String,
        secret: String,
        question_id: i64,
        state: ModQuestion,
    ) -> Result<EventInfo> {
        tracing::info!("mod_edit_question: {:?}", state);

        let mut entry = self.eventsdb.get(&id).await?;
        {
            let e = &mut entry.event;

            if e.deleted {
                return Err(InternalError::AccessingDeletedEvent(id));
            }

            if e.is_timed_out_and_free() {
                return Err(InternalError::TimedOutFreeEvent(id));
            }

            // fail closed: reject unless a present token equals the secret (a `None` token rejects).
            if e.tokens.moderator_token.as_deref() != Some(secret.as_str()) {
                return Err(InternalError::WrongModeratorToken(id));
            }

            let q = e
                .questions
                .iter_mut()
                .find(|q| q.id == question_id)
                .ok_or_else(|| InternalError::General("q not found".into()))?;

            q.hidden = state.hide;
            q.answered = state.answered;

            if q.screening && state.screened {
                q.screening = false;
            }
            if q.screening && state.hide {
                //hiding an unscreened question equals a dis-approval
                q.screening = false;
            }
        }

        entry.bump();

        let e = entry.event.clone();

        self.eventsdb.put(entry).await?;

        self.notify_subscribers(&id, Notification::Question(question_id))
            .await;

        Ok(e.into())
    }

    pub async fn mod_edit_event(
        &self,
        id: String,
        secret: String,
        changes: ModEvent,
    ) -> Result<EventInfo> {
        let mut entry = self.eventsdb.get(&id).await?;

        let e = &mut entry.event;

        if e.deleted {
            return Err(InternalError::AccessingDeletedEvent(id));
        }

        if e.is_timed_out_and_free() {
            return Err(InternalError::TimedOutFreeEvent(id));
        }

        // fail closed: reject unless a present token equals the secret (a `None` token rejects).
        if e.tokens.moderator_token.as_deref() != Some(secret.as_str()) {
            return Err(InternalError::WrongModeratorToken(id));
        }

        if let Some(state) = changes.state {
            e.state = state;
        }
        if let Some(screening) = changes.screening {
            e.do_screening = screening;
        }
        if let Some(password) = changes.password {
            self.mod_edit_password(e, password).await?;
        }
        if let Some(current_tag) = &changes.current_tag {
            self.mod_edit_tag(e, current_tag).await?;
        }
        if let Some(context_link) = &changes.context {
            self.mod_context(e, context_link).await?;
        }
        if let Some(meta) = &changes.meta {
            self.mod_meta(e, meta).await?;
        }
        if let Some(color) = &changes.color {
            self.mod_color(e, color).await?;
        }

        let result = e.clone();

        entry.bump();

        self.eventsdb.put(entry).await?;

        self.notify_subscribers(&id, Notification::Event).await;

        Ok(result.into())
    }

    pub fn subscription_url(&self) -> Result<SubscriptionUrlResponse> {
        let url = self.payment.subscription_url()?.to_string();
        let portal_url = self.payment.portal_login_url_cached().map(String::from);
        Ok(SubscriptionUrlResponse { url, portal_url })
    }

    pub async fn subscription_checkout(
        &self,
        payload: shared::SubscriptionCheckout,
    ) -> Result<SubscriptionResponse> {
        let customer = match payload {
            shared::SubscriptionCheckout::CheckoutId(checkout) => {
                self.payment.subscription_checkout(checkout).await?
            }
        };

        tracing::info!(customer, "customer id retrieved");

        let email = self.payment.customer_email(customer.as_str()).await?;

        tracing::info!(email_found = %email.is_some(), "customer email retrieved");

        let portal_url = match self
            .payment
            .customer_portal_url(&customer, &self.base_url)
            .await
        {
            Ok(url) => Some(url),
            Err(e) => {
                tracing::warn!(error = %e, "failed to create customer portal session");
                None
            }
        };

        Ok(SubscriptionResponse {
            customer,
            email,
            portal_url,
        })
    }

    /// Mails the subscription link to its owner. Runs in the background and reports nothing,
    /// so neither response nor timing reveals who is subscribed.
    pub fn recover_subscription(&self, email: &str, ip: Option<IpAddr>) -> Result<()> {
        let email = email.trim().to_string();

        if email.is_empty() || shared::CreateEventValidation::check_email(&email).is_some() {
            return Err(InternalError::InvalidEmail);
        }

        // stay silent: an error here would hint at how long lookups take
        let Ok(slot) = Arc::clone(&self.recover_slots).try_acquire_owned() else {
            tracing::info!("recover: too many requests in progress");
            return Ok(());
        };

        let app = self.clone();

        tokio::spawn(async move {
            let _slot = slot;

            if timeout(RECOVER_TIMEOUT, app.send_subscription_link(&email, ip))
                .await
                .is_err()
            {
                tracing::error!("recover timed out");
            }
        });

        Ok(())
    }

    async fn send_subscription_link(&self, email: &str, ip: Option<IpAddr>) {
        match self.subscription_link(email, ip).await {
            Ok(Some((receiver, link))) => {
                if let Err(e) = self.mail_config.send_recover_mail(receiver, &link).await {
                    tracing::error!("recover mail send error: {e}");
                }
            }
            Ok(None) => tracing::info!("recover mail not sent"),
            Err(e) => tracing::error!("recover lookup error: {}", e.kind()),
        }
    }

    /// Receiver and link to send for `email`; `None` if not subscribed or rate limited.
    async fn subscription_link(
        &self,
        email: &str,
        ip: Option<IpAddr>,
    ) -> std::result::Result<Option<(String, String)>, PaymentError> {
        let ip = ip.map_or_else(|| "unknown".to_string(), |ip| ip.to_string());

        if !self
            .rate_limiter
            .allow(
                &format!("recover/ip/{ip}"),
                RECOVER_LIMIT_IP,
                RECOVER_WINDOW_IP,
            )
            .await
        {
            tracing::info!("recover: ip rate limited");
            return Ok(None);
        }

        let Some((customer, receiver)) = self.payment.active_customer_by_email(email).await? else {
            return Ok(None);
        };

        // only count actual mails, otherwise others could use up a subscriber's limit
        if !self
            .rate_limiter
            .allow(
                &format!("recover/email/{}", email_fingerprint(&receiver)),
                RECOVER_LIMIT_EMAIL,
                RECOVER_WINDOW_EMAIL,
            )
            .await
        {
            tracing::info!("recover: email rate limited");
            return Ok(None);
        }

        let link = format!("{}/newevent?customer={customer}", self.base_url);

        Ok(Some((receiver, link)))
    }

    pub async fn delete_event(&self, id: String, secret: String) -> Result<()> {
        let mut entry = self.eventsdb.get(&id).await?;

        let e = &mut entry.event;

        // fail closed: reject unless a present token equals the secret (a `None` token rejects).
        if e.tokens.moderator_token.as_deref() != Some(secret.as_str()) {
            return Err(InternalError::WrongModeratorToken(id));
        }

        e.deleted = true;
        e.delete_time_unix = timestamp_now();

        entry.bump();

        self.eventsdb.put(entry).await?;

        self.notify_subscribers(&id, Notification::Event).await;

        Ok(())
    }

    pub async fn request_premium_upgrade(
        &self,
        id: String,
        secret: String,
        admin: bool,
        payload: shared::ModRequestPremium,
    ) -> Result<EventUpgradeResponse> {
        let mut entry = self.eventsdb.get(&id).await?;

        let e = &mut entry.event;

        if e.deleted {
            return Err(InternalError::AccessingDeletedEvent(id));
        }

        let response = if admin {
            let upgraded = self
                .upgrade_event(id, PremiumOrder::Admin("unknown".into()))
                .await?;
            if !upgraded {
                tracing::error!("admin upgrade failed");
            }
            EventUpgradeResponse::AdminUpgrade
        } else {
            // fail closed: reject unless a present token equals the secret (a `None` token rejects).
            if e.tokens.moderator_token.as_deref() != Some(secret.as_str()) {
                return Err(InternalError::WrongModeratorToken(id));
            }

            let mod_url = self.mod_link(&e.tokens);
            let approve_url = self
                .payment
                .create_order(
                    &e.tokens.public_token,
                    &mod_url,
                    &format!("{mod_url}?payment=true&token={{CHECKOUT_SESSION_ID}}"),
                )
                .await?;

            EventUpgradeResponse::Redirect { url: approve_url }
        };

        task::spawn({
            let tracking = self.tracking.clone();
            let event = e.tokens.public_token.clone();
            let context = format!("{:?}", payload.context);
            async move {
                let _ = tracking.track_event_request_upgrade(event, context).await;
            }
        });

        Ok(response)
    }

    #[instrument(skip(self))]
    pub async fn premium_capture(
        &self,
        id: String,
        stripe_order_id: String,
    ) -> Result<PaymentCapture> {
        tracing::info!("premium_capture");

        let (event_id, complete) = self
            .payment
            .retrieve_event_state(stripe_order_id.clone())
            .await?;

        if event_id != id {
            return Err(InternalError::General("invalid parameter".into()));
        }

        let order_captured = complete;

        if order_captured {
            self.upgrade_event(id, PremiumOrder::StripeSessionId(stripe_order_id))
                .await?;
        }

        Ok(PaymentCapture { order_captured })
    }

    #[instrument(skip(self))]
    pub async fn payment_webhook(&self, stripe_session_id: String, event_id: String) -> Result<()> {
        tracing::info!("order processing");

        if !self
            .upgrade_event(event_id, PremiumOrder::StripeSessionId(stripe_session_id))
            .await?
        {
            tracing::warn!("webhook failed");
        }

        Ok(())
    }

    #[instrument(skip(self))]
    async fn upgrade_event(&self, event: String, order_id: PremiumOrder) -> Result<bool> {
        tracing::info!("upgrade_event");

        let mut entry = self.eventsdb.get(&event).await?;

        if entry.event.premium() {
            tracing::info!("event already premium");
            return Ok(true);
        }

        entry.event.premium_id = Some(order_id.clone());

        entry.bump();

        let (name, long_url, age) = (
            entry.event.data.name.clone(),
            entry.event.data.long_url.clone().unwrap_or_default(),
            entry.event.age_in_seconds(),
        );

        self.eventsdb.put(entry).await?;

        self.notify_subscribers(&event, Notification::Event).await;

        self.tracking
            .track_event_upgrade(event.clone(), name, long_url, age, order_id.into())
            .await?;

        Ok(true)
    }

    //TODO: fix clippy-allow
    #[allow(clippy::cast_possible_wrap)]
    pub async fn add_question(
        &self,
        id: String,
        question: shared::AddQuestion,
    ) -> Result<QuestionItem> {
        let trimmed_question = question.text.trim().to_string();

        let mut validation = shared::AddQuestionValidation::default();

        validation.check(&trimmed_question);

        if validation.has_any() {
            return Err(InternalError::AddQuestionValidation(validation));
        }

        let mut entry = self.eventsdb.get(&id).await?;

        let e = &mut entry.event;

        if e.is_timed_out_and_free() {
            return Err(InternalError::TimedOutFreeEvent(id));
        }

        if e.questions.len() > 500 {
            bail!("max number of questions reached");
        }

        if !matches!(e.state.state, States::Open) {
            bail!("event not open");
        }

        if e.questions
            .iter()
            .any(|q| q.text.trim() == trimmed_question)
        {
            return Err(InternalError::DuplicateQuestion);
        }

        let question_id = e.questions.len() as i64;

        let question = shared::QuestionItem {
            text: trimmed_question,
            answered: false,
            create_time_unix: timestamp_now(),
            hidden: false,
            screening: e.do_screening,
            id: question_id,
            likes: 1,
            tag: question.tag.or(e.tags.current_tag),
        };

        e.questions.push(question.clone());

        entry.bump();

        self.eventsdb.put(entry).await?;

        self.notify_subscribers(&id, Notification::Question(question_id))
            .await;

        self.tracking
            .track_event_question_added(id.clone(), question_id.saturating_add(1))
            .await?;

        Ok(question)
    }

    pub async fn edit_like(&self, id: String, edit: shared::EditLike) -> Result<QuestionItem> {
        let mut entry = self.eventsdb.get(&id).await?;

        let e = &mut entry.event;

        if e.is_timed_out_and_free() {
            return Err(InternalError::TimedOutFreeEvent(id));
        }

        if matches!(e.state.state, States::Closed) {
            bail!("event closed");
        }

        if let Some(f) = e.questions.iter_mut().find(|e| e.id == edit.question_id) {
            f.likes = if edit.like {
                f.likes.saturating_add(1)
            } else {
                f.likes.saturating_sub(1)
            };

            let res = f.clone();

            entry.bump();

            self.eventsdb.put(entry).await?;

            self.notify_subscribers(&id, Notification::Question(edit.question_id))
                .await;

            Ok(res)
        } else {
            bail!("question not found")
        }
    }

    // TODO: cleanup
    #[allow(clippy::cognitive_complexity)]
    pub async fn push_subscriber(&self, ws: WebSocket, id: String) {
        use futures_util::StreamExt;

        let (ws_sender, mut ws_receiver) = ws.split();

        let user_id = NEXT_USER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        let send_channel = Self::create_send_channel(ws_sender);

        self.channels
            .write()
            .await
            .insert(user_id, (id.clone(), send_channel.clone()));

        self.viewers.add(&id).await;

        self.notify_viewer_count_change(&id);

        tracing::info!(
            "user connected: {} ({} total)",
            user_id,
            self.channels.read().await.len()
        );

        while let Some(result) = ws_receiver.next().await {
            let msg = match result {
                Ok(msg) => msg,
                Err(e) => {
                    tracing::info!("websocket receive err (id={}): '{}'", user_id, e);
                    break;
                }
            };

            //allow receiving `p` for app based pings
            if !matches!(&msg, Message::Text(text) if text=="p") {
                match &msg {
                    //TODO: do we need to respond manually?
                    Message::Ping(_) => tracing::info!("received msg:ping"),
                    Message::Pong(_) => tracing::warn!("received msg:pong"),
                    Message::Text(txt) => tracing::warn!("received msg:text: '{txt}'"),
                    Message::Binary(bin) => tracing::warn!("received msg:binary: {}b", bin.len()),
                    Message::Close(frame) => tracing::info!("received msg:close: {frame:?}"),
                }

                let (disconnect, sent_data) = match msg {
                    Message::Ping(_) | Message::Pong(_) => (false, false),
                    Message::Close(_) => (true, false),
                    _ => (true, true),
                };

                if disconnect {
                    if sent_data {
                        tracing::warn!("user:{} sent data, disconnecting", user_id);
                    }
                    break;
                }
            }

            if self.is_shutting_down() {
                tracing::info!("shutdown: close client connection [{user_id}]");

                if let Err(e) = send_channel.send(Ok(Message::Close(Some(CloseFrame {
                    code: RESTART,
                    reason: "server shutdown".into(),
                })))) {
                    tracing::error!("shutdown error: {e}");
                }

                break;
            }
        }

        tracing::info!(
            "user disconnected: {} ({} remain)",
            user_id,
            self.channels.read().await.len().saturating_sub(1)
        );

        self.viewers.remove(&id).await;

        //Note: lets not spam everyone if its a shutdown
        if !self.is_shutting_down() {
            self.notify_viewer_count_change(&id);
        }

        self.channels.write().await.remove(&user_id);
    }

    fn is_shutting_down(&self) -> bool {
        self.shutdown.load(Ordering::Relaxed)
    }

    fn notify_viewer_count_change(&self, event: &str) {
        let event = event.to_string();
        let app = self.clone();

        tokio::spawn(async move {
            let count = app.viewers.count(&event).await;

            tracing::info!("notify viewer count: {count}");

            app.notify_subscribers(&event, Notification::Viewers(count))
                .await;
        });
    }

    fn create_send_channel(
        ws_sender: futures_util::stream::SplitSink<WebSocket, axum::extract::ws::Message>,
    ) -> OutBoundChannel {
        use futures_util::FutureExt;
        use futures_util::StreamExt;
        use tokio_stream::wrappers::UnboundedReceiverStream;

        let (sender, receiver) = mpsc::unbounded_channel();
        let rx = UnboundedReceiverStream::new(receiver);

        tokio::task::spawn(rx.forward(ws_sender).map(|result| {
            if let Err(e) = result {
                let error_string_lowcase = e.to_string().to_lowercase();
                let well_known = error_string_lowcase.starts_with("connection closed normally")
                    || error_string_lowcase.starts_with("trying to work with closed connection");
                if !well_known {
                    tracing::warn!("websocket send error: {}", e);
                }
            }
        }));

        sender
    }

    async fn notify_subscribers(&self, event_id: &str, n: Notification) {
        let msg = match n {
            Notification::Event => "e".to_string(),
            Notification::Question(id) => format!("q:{id}"),
            Notification::Viewers(count) => format!("v:{count}"),
        };

        self.pubsub_publish.publish(event_id, &msg).await;
    }

    fn send_mail(
        &self,
        event_id: String,
        receiver: String,
        event_name: String,
        public_link: String,
        mod_link: String,
    ) {
        if receiver.trim().is_empty() {
            tracing::debug!("mail not sent, no receiver specified");
            return;
        }

        let mail = self.mail_config.clone();

        tokio::spawn(async move {
            if let Err(e) = mail
                .send_mail(
                    event_id,
                    receiver.clone(),
                    event_name,
                    public_link,
                    mod_link,
                )
                .await
            {
                tracing::error!("mail send error: {e}");
            }
        });
    }

    async fn mod_edit_password(
        &self,
        e: &mut ApiEventInfo,
        password: shared::EventPassword,
    ) -> Result<()> {
        let edit_type = match (e.password.is_enabled(), password.is_enabled()) {
            (false, true) => Some(EditEvent::Enabled),
            (true, false) => Some(EditEvent::Disabled),
            (true, true) => Some(EditEvent::Changed),
            _ => None,
        };

        if let Some(edit_type) = edit_type {
            self.tracking
                .track_event_password_set(e.tokens.public_token.clone(), edit_type)
                .await?;
        }

        e.password = password;

        Ok(())
    }

    async fn mod_edit_tag(
        &self,
        e: &mut ApiEventInfo,
        current_tag: &shared::CurrentTag,
    ) -> Result<()> {
        if !e.premium() {
            return Err(InternalError::PremiumOnlyFeature(
                e.tokens.public_token.clone(),
            ));
        }

        let edit_type = match (e.tags.current_tag.is_some(), current_tag.is_enabled()) {
            (false, true) => Some(EditEvent::Enabled),
            (true, false) => Some(EditEvent::Disabled),
            (true, true) => Some(EditEvent::Changed),
            _ => None,
        };

        if let Some(edit_type) = edit_type {
            self.tracking
                .track_event_tag_set(e.tokens.public_token.clone(), edit_type, e.age_in_seconds())
                .await?;
        }

        if let shared::CurrentTag::Enabled(tag) = &current_tag {
            let mut validation = TagValidation::default();
            validation.check(tag);

            if validation.has_any() {
                return Err(InternalError::TagValidation(validation));
            }

            if !e.tags.set_or_add_tag(tag) {
                bail!("max tags reached");
            }
        } else {
            e.tags.current_tag = None;
        }

        Ok(())
    }

    async fn mod_context(
        &self,
        e: &mut ApiEventInfo,
        context_link: &shared::EditContextLink,
    ) -> Result<()> {
        if !e.premium() {
            return Err(InternalError::PremiumOnlyFeature(
                e.tokens.public_token.clone(),
            ));
        }

        match context_link {
            shared::EditContextLink::Disabled => e.context = vec![],
            shared::EditContextLink::Enabled(item) => {
                let mut validation = ContextValidation::default();

                validation.check(&item.label, &item.url);
                if validation.has_any() {
                    return Err(InternalError::ContextValidation(validation));
                }

                e.context = vec![item.clone()];

                self.tracking
                    .track_event_context_set(e.tokens.public_token.clone(), &item.label, &item.url)
                    .await?;
            }
        }

        Ok(())
    }

    async fn mod_meta(&self, e: &mut ApiEventInfo, edit: &shared::EditMetaData) -> Result<()> {
        if !shared::EventInfo::during_first_day(e.create_time_unix) {
            bail!("event meta can only be changed during first 24h")
        }

        let validation =
            shared::CreateEventValidation::default().check(&edit.title, &edit.description, "");
        if validation.has_any() {
            return Err(InternalError::MetaValidation(edit.clone()));
        }

        e.data.name.clone_from(&edit.title);
        e.data.description.clone_from(&edit.description);

        self.tracking
            .track_event_meta_change(e.tokens.public_token.clone(), edit)
            .await?;

        Ok(())
    }

    async fn mod_color(&self, e: &mut ApiEventInfo, color: &shared::EditColor) -> Result<()> {
        e.data.color = Some(Color(color.0.clone()));

        self.tracking
            .track_event_color_change(e.tokens.public_token.clone(), color, e.premium())
            .await?;

        Ok(())
    }
}

#[async_trait]
impl PubSubReceiver for App {
    async fn notify(&self, topic: &str, payload: &str) {
        let msg = Message::Text(payload.to_string());

        //TODO: lookup subscriber based on topic name
        // send() is sync, so we hold the read guard across the loop instead of cloning the map;
        // the caller already spawns notify(), so no inner spawn.
        let receivers = self.channels.read().await;
        for (_user_id, (_id, c)) in receivers.iter().filter(|(_, (id, _))| id.as_str() == topic) {
            if let Err(e) = c.send(Ok(msg.clone())) {
                if let Err(inner_err) = &e.0 {
                    tracing::error!("pubsub send err: {} ({})", e, inner_err);
                } else {
                    tracing::info!("pubsub not sent: {}", e);
                }
            }
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::{
        eventsdb::{InMemoryEventsDB, PremiumOrder, event_key},
        pubsub::{PubSubInMemory, PubSubReceiverInMemory},
        rate_limit::MockRateLimiter,
        viewers::MockViewers,
    };
    use pretty_assertions::{assert_eq, assert_ne};
    use shared::{
        AddQuestion, CurrentTag, EventData, TEST_EVENT_DESC, TEST_EVENT_NAME, TEST_VALID_QUESTION,
        TagId,
    };
    use std::sync::Arc;

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_event_create_fail_validation() {
        let app = App::new(
            Arc::new(InMemoryEventsDB::default()),
            Arc::new(PubSubInMemory::default()),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let res = app
            .create_event(AddEvent {
                data: EventData {
                    name: String::from("too short"),
                    ..EventData::default()
                },
                moderator_email: None,
                test: false,
                customer: None,
            })
            .await;

        assert!(res.is_err());
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_event_create_email_fail_validation() {
        let app = App::new(
            Arc::new(InMemoryEventsDB::default()),
            Arc::new(PubSubInMemory::default()),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let res = app
            .create_event(AddEvent {
                data: EventData {
                    name: TEST_EVENT_NAME.to_string(),
                    description: TEST_EVENT_DESC.to_string(),
                    ..EventData::default()
                },
                moderator_email: Option::Some("a@a".to_string()),
                test: false,
                customer: None,
            })
            .await;

        assert!(res.is_err());
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_mod_auth_fails_closed_on_missing_token() {
        // Regression: a moderator guard must reject a provided secret when the stored
        // moderator_token is None, instead of silently treating the caller as a mod.
        let events = Arc::new(InMemoryEventsDB::default());
        let app = App::new(
            events.clone(),
            Arc::new(PubSubInMemory::default()),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let res = app
            .create_event(AddEvent {
                data: EventData {
                    name: TEST_EVENT_NAME.to_string(),
                    description: TEST_EVENT_DESC.to_string(),
                    ..EventData::default()
                },
                moderator_email: None,
                test: false,
                customer: None,
            })
            .await
            .unwrap();

        let id = res.tokens.public_token.clone();
        let secret = res.tokens.moderator_token.clone().unwrap();

        // Simulate a stored event that has no moderator token.
        events
            .db
            .lock()
            .await
            .get_mut(&event_key(&id))
            .unwrap()
            .event
            .tokens
            .moderator_token = None;

        // The previously-valid secret must now be rejected, not accepted.
        let err = app.delete_event(id, secret).await.unwrap_err();
        assert!(matches!(err, InternalError::WrongModeratorToken(_)));
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_event_create_email_pass_validation() {
        let app = App::new(
            Arc::new(InMemoryEventsDB::default()),
            Arc::new(PubSubInMemory::default()),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let res = app
            .create_event(AddEvent {
                data: EventData {
                    name: TEST_EVENT_NAME.to_string(),
                    description: TEST_EVENT_DESC.to_string(),
                    ..EventData::default()
                },
                moderator_email: Option::Some("testuser@live-ask.com".to_string()),
                test: false,
                customer: None,
            })
            .await;

        assert!(res.is_ok());
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_event_create() {
        let eventdb = Arc::new(InMemoryEventsDB::default());
        let app = App::new(
            eventdb.clone(),
            Arc::new(PubSubInMemory::default()),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        app.create_event(AddEvent {
            data: EventData {
                name: String::from("123456789"),
                description: String::from("123456789 123456789 123456789 !"),
                ..EventData::default()
            },
            moderator_email: None,
            test: false,
            customer: None,
        })
        .await
        .unwrap();

        assert_eq!(eventdb.db.lock().await.len(), 1);
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_event_mod_question_notification() {
        let pubsubreceiver = Arc::new(PubSubReceiverInMemory::default());
        let pubsub = PubSubInMemory::default();
        pubsub.set_receiver(pubsubreceiver.clone()).await;
        let app = App::new(
            Arc::new(InMemoryEventsDB::default()),
            Arc::new(pubsub),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let res = app
            .create_event(AddEvent {
                data: EventData {
                    name: String::from("123456789"),
                    description: String::from("123456789 123456789 123456789 !"),
                    ..EventData::default()
                },
                moderator_email: None,
                test: false,
                customer: None,
            })
            .await
            .unwrap();

        let q = app
            .add_question(
                res.tokens.public_token.clone(),
                AddQuestion {
                    text: String::from(TEST_VALID_QUESTION),
                    tag: None,
                },
            )
            .await
            .unwrap();

        app.mod_edit_question(
            res.tokens.public_token.clone(),
            res.tokens.moderator_token.unwrap(),
            q.id,
            ModQuestion {
                hide: true,
                answered: false,
                screened: true,
            },
        )
        .await
        .unwrap();

        assert_eq!(
            pubsubreceiver.log.read().await[0].clone(),
            (res.tokens.public_token.clone(), format!("q:{}", q.id))
        );

        assert_eq!(
            pubsubreceiver.log.read().await[1].clone(),
            (res.tokens.public_token.clone(), format!("q:{}", q.id))
        );
    }

    #[tokio::test]
    async fn test_notify_fans_out_only_to_matching_topic() {
        let app = App::new(
            Arc::new(InMemoryEventsDB::default()),
            Arc::new(PubSubInMemory::default()),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let (tx_match, mut rx_match) = mpsc::unbounded_channel();
        let (tx_other, mut rx_other) = mpsc::unbounded_channel();
        {
            let mut channels = app.channels.write().await;
            channels.insert(1, ("topic-a".to_string(), tx_match));
            channels.insert(2, ("topic-b".to_string(), tx_other));
        }

        app.notify("topic-a", "hello").await;

        match rx_match.try_recv().unwrap().unwrap() {
            Message::Text(t) => assert_eq!(t, "hello"),
            other => panic!("unexpected message: {other:?}"),
        }
        // exactly one message to the matching topic, none to the other
        assert!(rx_match.try_recv().is_err());
        assert!(rx_other.try_recv().is_err());
    }

    #[tokio::test]
    async fn test_shutdown_closes_all_connections_with_restart() {
        let app = App::new(
            Arc::new(InMemoryEventsDB::default()),
            Arc::new(PubSubInMemory::default()),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let (tx_a, mut rx_a) = mpsc::unbounded_channel();
        let (tx_b, mut rx_b) = mpsc::unbounded_channel();
        {
            let mut channels = app.channels.write().await;
            channels.insert(1, ("event-a".to_string(), tx_a));
            channels.insert(2, ("event-b".to_string(), tx_b));
        }

        // proactively closes every socket regardless of topic, without waiting for a client msg
        app.close_all_connections().await;

        for rx in [&mut rx_a, &mut rx_b] {
            match rx.try_recv().unwrap().unwrap() {
                Message::Close(Some(frame)) => assert_eq!(frame.code, RESTART),
                other => panic!("expected RESTART close frame, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_screening_question() {
        let pubsubreceiver = Arc::new(PubSubReceiverInMemory::default());
        let pubsub = PubSubInMemory::default();
        pubsub.set_receiver(pubsubreceiver.clone()).await;
        let events = Arc::new(InMemoryEventsDB::default());
        let app = App::new(
            events.clone(),
            Arc::new(pubsub),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let res = app
            .create_event(AddEvent {
                data: EventData {
                    name: String::from("123456789"),
                    description: String::from("123456789 123456789 123456789 !"),
                    ..EventData::default()
                },
                moderator_email: None,
                test: false,
                customer: None,
            })
            .await
            .unwrap();

        events
            .db
            .lock()
            .await
            .get_mut(&event_key(&res.tokens.public_token))
            .unwrap()
            .event
            .do_screening = true;

        let q = app
            .add_question(
                res.tokens.public_token.clone(),
                AddQuestion {
                    text: String::from(TEST_VALID_QUESTION),
                    tag: None,
                },
            )
            .await
            .unwrap();

        assert_eq!(q.screening, true);

        let e = app
            .get_event(res.tokens.public_token.clone(), None, false, None)
            .await
            .unwrap();

        assert_eq!(e.info.questions.len(), 0);

        let e = app
            .get_event(
                res.tokens.public_token.clone(),
                Some(res.tokens.moderator_token.clone().unwrap()),
                false,
                None,
            )
            .await
            .unwrap();

        assert_eq!(e.info.questions.len(), 1);

        app.mod_edit_question(
            res.tokens.public_token.clone(),
            res.tokens.moderator_token.clone().unwrap(),
            q.id,
            ModQuestion {
                hide: false,
                answered: false,
                screened: true,
            },
        )
        .await
        .unwrap();

        let e = app
            .get_event(res.tokens.public_token.clone(), None, false, None)
            .await
            .unwrap();

        assert_eq!(e.info.questions.len(), 1);
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_screening_question_disapprove() {
        let pubsubreceiver = Arc::new(PubSubReceiverInMemory::default());
        let pubsub = PubSubInMemory::default();
        pubsub.set_receiver(pubsubreceiver.clone()).await;
        let events = Arc::new(InMemoryEventsDB::default());
        let app = App::new(
            events.clone(),
            Arc::new(pubsub),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let res = app
            .create_event(AddEvent {
                data: EventData {
                    name: String::from("123456789"),
                    description: String::from("123456789 123456789 123456789 !"),
                    ..EventData::default()
                },
                moderator_email: None,
                test: false,
                customer: None,
            })
            .await
            .unwrap();

        events
            .db
            .lock()
            .await
            .get_mut(&event_key(&res.tokens.public_token))
            .unwrap()
            .event
            .do_screening = true;

        let q = app
            .add_question(
                res.tokens.public_token.clone(),
                AddQuestion {
                    text: String::from(TEST_VALID_QUESTION),
                    tag: None,
                },
            )
            .await
            .unwrap();

        assert_eq!(q.screening, true);

        let e = app
            .get_event(res.tokens.public_token.clone(), None, false, None)
            .await
            .unwrap();

        assert_eq!(e.info.questions.len(), 0);

        let e = app
            .mod_edit_question(
                res.tokens.public_token.clone(),
                res.tokens.moderator_token.clone().unwrap(),
                q.id,
                ModQuestion {
                    hide: true,
                    answered: false,
                    screened: false,
                },
            )
            .await
            .unwrap();

        assert_eq!(e.questions[0].screening, false);
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_screening_enable() {
        let pubsubreceiver = Arc::new(PubSubReceiverInMemory::default());
        let pubsub = PubSubInMemory::default();
        pubsub.set_receiver(pubsubreceiver.clone()).await;
        let events = Arc::new(InMemoryEventsDB::default());
        let app = App::new(
            events.clone(),
            Arc::new(pubsub),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let res = app
            .create_event(AddEvent {
                data: EventData {
                    name: String::from("123456789"),
                    description: String::from("123456789 123456789 123456789 !"),
                    ..EventData::default()
                },
                moderator_email: None,
                test: false,
                customer: None,
            })
            .await
            .unwrap();

        events
            .db
            .lock()
            .await
            .get_mut(&event_key(&res.tokens.public_token))
            .unwrap()
            .event
            .premium_id = Some(PremiumOrder::PaypalOrderId(String::from("foo")));

        let e = app
            .mod_edit_event(
                res.tokens.public_token.clone(),
                res.tokens.moderator_token.clone().unwrap(),
                ModEvent {
                    screening: Some(true),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        assert!(e.is_screening());
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_duplicate_question_check() {
        let pubsubreceiver = Arc::new(PubSubReceiverInMemory::default());
        let pubsub = PubSubInMemory::default();
        pubsub.set_receiver(pubsubreceiver.clone()).await;
        let events = Arc::new(InMemoryEventsDB::default());
        let app = App::new(
            events.clone(),
            Arc::new(pubsub),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let res = app
            .create_event(AddEvent {
                data: EventData {
                    name: String::from("123456789"),
                    description: String::from("123456789 123456789 123456789 !"),
                    ..EventData::default()
                },
                moderator_email: None,
                test: false,
                customer: None,
            })
            .await
            .unwrap();

        app.add_question(
            res.tokens.public_token.clone(),
            AddQuestion {
                text: String::from(TEST_VALID_QUESTION),
                tag: None,
            },
        )
        .await
        .unwrap();

        let request = app
            .add_question(
                res.tokens.public_token.clone(),
                AddQuestion {
                    text: String::from(TEST_VALID_QUESTION),
                    tag: None,
                },
            )
            .await;

        assert!(matches!(
            request.unwrap_err(),
            InternalError::DuplicateQuestion
        ))
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_password_protection() {
        let pubsubreceiver = Arc::new(PubSubReceiverInMemory::default());
        let pubsub = PubSubInMemory::default();
        pubsub.set_receiver(pubsubreceiver.clone()).await;
        let events = Arc::new(InMemoryEventsDB::default());
        let app = App::new(
            events.clone(),
            Arc::new(pubsub),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let res = app
            .create_event(AddEvent {
                data: EventData {
                    name: String::from("123456789"),
                    description: String::from("123456789 123456789 123456789 !"),
                    ..EventData::default()
                },
                moderator_email: None,
                test: false,
                customer: None,
            })
            .await
            .unwrap();

        let event_id = res.tokens.public_token.clone();
        let mod_token = res.tokens.moderator_token.clone().unwrap();

        let question_text = "very long, sophisticated question you can ask!";
        app.add_question(
            event_id.clone(),
            AddQuestion {
                text: String::from(question_text),
                tag: None,
            },
        )
        .await
        .unwrap();

        app.mod_edit_event(
            event_id.clone(),
            mod_token.clone(),
            ModEvent {
                password: Some(shared::EventPassword::Enabled(String::from("pwd"))),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        // locked: no grant -> masked + wrong-password flag
        let e = app
            .get_event(event_id.clone(), None, false, None)
            .await
            .unwrap();

        assert_ne!(&e.info.questions[0].text, question_text);
        assert!(e.flags.contains(EventResponseFlags::WRONG_PASSWORD));

        // unlocked: grant carries the fingerprint of the current password -> full data
        let e = app
            .get_event(
                event_id.clone(),
                None,
                false,
                Some(crate::utils::pwd_fingerprint("pwd")),
            )
            .await
            .unwrap();

        assert_eq!(&e.info.questions[0].text, question_text);
        assert!(!e.flags.contains(EventResponseFlags::WRONG_PASSWORD));

        // rotated password -> the old grant fingerprint no longer matches -> re-masked
        app.mod_edit_event(
            event_id.clone(),
            mod_token.clone(),
            shared::ModEvent {
                password: Some(shared::EventPassword::Enabled("rotated".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let e = app
            .get_event(
                event_id.clone(),
                None,
                false,
                Some(crate::utils::pwd_fingerprint("pwd")),
            )
            .await
            .unwrap();

        assert_ne!(&e.info.questions[0].text, question_text);
        assert!(e.flags.contains(EventResponseFlags::WRONG_PASSWORD));
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_event_question_tags() {
        let pubsubreceiver = Arc::new(PubSubReceiverInMemory::default());
        let pubsub = PubSubInMemory::default();
        pubsub.set_receiver(pubsubreceiver.clone()).await;
        let events = Arc::new(InMemoryEventsDB::default());
        let app = App::new(
            events.clone(),
            Arc::new(pubsub),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        );

        let res = app
            .create_event(AddEvent {
                data: EventData {
                    name: String::from("123456789"),
                    description: String::from("123456789 123456789 123456789 !"),
                    ..EventData::default()
                },
                moderator_email: None,
                test: false,
                customer: None,
            })
            .await
            .unwrap();

        events
            .db
            .lock()
            .await
            .get_mut(&event_key(&res.tokens.public_token))
            .unwrap()
            .event
            .premium_id = Some(PremiumOrder::PaypalOrderId(String::from("foo")));

        assert_eq!(
            app.mod_edit_event(
                res.tokens.public_token.clone(),
                res.tokens.moderator_token.clone().unwrap(),
                ModEvent {
                    current_tag: Some(CurrentTag::Enabled(String::from("tag1"))),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
            .tags
            .current_tag
            .unwrap(),
            TagId(0)
        );

        let request = app
            .add_question(
                res.tokens.public_token.clone(),
                AddQuestion {
                    text: String::from(TEST_VALID_QUESTION),
                    tag: None,
                },
            )
            .await
            .unwrap();

        assert_eq!(request.tag.unwrap(), TagId(0))
    }

    /// Stands in for Stripe: `sub@example.com` has an active subscription, `old@example.com`
    /// a canceled one. Like the real search it ignores case and returns partial matches.
    async fn fake_stripe() -> String {
        use axum::{
            Json, Router,
            extract::{Path, Query},
            routing::get,
        };
        use stripe::{Customer, Expandable, List, SearchList, Subscription, SubscriptionStatus};

        fn customer(id: &str, email: &str, status: SubscriptionStatus) -> Customer {
            Customer {
                id: id.parse().unwrap(),
                email: Some(email.into()),
                subscriptions: Some(List {
                    data: vec![Subscription {
                        id: "sub_1".parse().unwrap(),
                        status,
                        customer: Expandable::Id(id.parse().unwrap()),
                        ..Default::default()
                    }],
                    has_more: false,
                    total_count: None,
                    url: "/v1/subscriptions".into(),
                }),
                ..Default::default()
            }
        }

        fn by_id(id: &str) -> Customer {
            match id {
                "cus_active" => customer(id, "Sub@example.com", SubscriptionStatus::Active),
                "cus_partial" => customer(id, "x.sub@example.com", SubscriptionStatus::Active),
                "cus_canceled" => customer(id, "sub@example.com", SubscriptionStatus::Canceled),
                _ => customer(id, "Old@example.com", SubscriptionStatus::Canceled),
            }
        }

        let router = Router::new()
            .route(
                "/v1/customers/search",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    let ids: &[&str] = match q["query"].to_lowercase().as_str() {
                        r#"email:"sub@example.com""# => {
                            &["cus_partial", "cus_canceled", "cus_active"]
                        }
                        r#"email:"old@example.com""# => &["cus_old"],
                        r#"email:"partial@example.com""# => &["cus_partial"],
                        _ => &[],
                    };
                    Json(SearchList {
                        object: "search_result".into(),
                        data: ids.iter().map(|id| by_id(id)).collect(),
                        url: "/v1/customers/search".into(),
                        ..Default::default()
                    })
                }),
            )
            .route(
                "/v1/customers/:id",
                get(|Path(id): Path<String>| async move { Json(by_id(&id)) }),
            );

        let server =
            axum::Server::bind(&([127, 0, 0, 1], 0).into()).serve(router.into_make_service());
        let url = format!("http://{}/", server.local_addr());
        tokio::spawn(server);
        url
    }

    fn recover_app(stripe_url: &str, rate_limiter: MockRateLimiter) -> App {
        App::new(
            Arc::new(InMemoryEventsDB::default()),
            Arc::new(PubSubInMemory::default()),
            Arc::new(MockViewers::new()),
            Arc::new(rate_limiter),
            Arc::new(Payment::with_url(stripe_url)),
            Tracking::default(),
            String::from("https://site"),
        )
    }

    type Hits = Arc<std::sync::Mutex<Vec<(String, i64, usize)>>>;

    /// Records all hits and blocks keys starting with `blocked`.
    fn recording_limiter(blocked: Option<&'static str>) -> (MockRateLimiter, Hits) {
        let hits = Hits::default();
        let mut limiter = MockRateLimiter::new();
        limiter.expect_allow().returning({
            let hits = hits.clone();
            move |key, limit, window| {
                hits.lock().unwrap().push((key.to_string(), limit, window));
                blocked.is_none_or(|blocked| !key.starts_with(blocked))
            }
        });
        (limiter, hits)
    }

    #[tokio::test]
    async fn test_recover_link_ignores_case_and_limits_stored_email() {
        let stripe = fake_stripe().await;

        for email in ["sub@example.com", "SUB@Example.com"] {
            let (limiter, hits) = recording_limiter(None);

            // goes to the stored address, not the submitted one
            assert_eq!(
                recover_app(&stripe, limiter)
                    .subscription_link(email, Some([1, 2, 3, 4].into()))
                    .await
                    .unwrap(),
                Some((
                    "Sub@example.com".to_string(),
                    "https://site/newevent?customer=cus_active".to_string()
                ))
            );
            assert_eq!(
                *hits.lock().unwrap(),
                vec![
                    ("recover/ip/1.2.3.4".to_string(), 10, 3600),
                    (
                        format!("recover/email/{}", email_fingerprint("sub@example.com")),
                        3,
                        86400
                    ),
                ]
            );
        }
    }

    #[tokio::test]
    async fn test_recover_without_mail_keeps_email_limit() {
        let stripe = fake_stripe().await;
        let ip_hit = vec![("recover/ip/unknown".to_string(), 10, 3600)];

        for email in [
            "old@example.com",
            "unknown@example.com",
            "partial@example.com",
        ] {
            let (limiter, hits) = recording_limiter(None);
            let link = recover_app(&stripe, limiter)
                .subscription_link(email, None)
                .await
                .unwrap();
            assert_eq!(link, None, "{email}");
            assert_eq!(*hits.lock().unwrap(), ip_hit, "{email}");
        }

        let (limiter, hits) = recording_limiter(None);
        recover_app("http://127.0.0.1:1/", limiter)
            .subscription_link("sub@example.com", None)
            .await
            .unwrap_err();
        assert_eq!(*hits.lock().unwrap(), ip_hit);
    }

    #[tokio::test]
    async fn test_recover_link_rate_limited() {
        let stripe = fake_stripe().await;

        for blocked in ["recover/ip/", "recover/email/"] {
            let (limiter, _) = recording_limiter(Some(blocked));

            assert_eq!(
                recover_app(&stripe, limiter)
                    .subscription_link("sub@example.com", None)
                    .await
                    .unwrap(),
                None
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn test_recover_tasks_are_bounded_and_time_out() {
        #[derive(Default)]
        struct HangingLimiter(AtomicUsize);

        #[async_trait]
        impl RateLimiter for HangingLimiter {
            async fn allow(&self, _: &str, _: i64, _: usize) -> bool {
                self.0.fetch_add(1, Ordering::Relaxed);
                std::future::pending().await
            }
        }

        let limiter = Arc::new(HangingLimiter::default());
        let mut app = recover_app("http://127.0.0.1:1/", MockRateLimiter::new());
        app.rate_limiter = limiter.clone();

        for _ in 0..RECOVER_MAX_TASKS + 5 {
            app.recover_subscription("sub@example.com", None).unwrap();
        }

        sleep(Duration::from_secs(1)).await;
        assert_eq!(limiter.0.load(Ordering::Relaxed), RECOVER_MAX_TASKS);
        assert_eq!(app.recover_slots.available_permits(), 0);

        sleep(RECOVER_TIMEOUT).await;
        assert_eq!(app.recover_slots.available_permits(), RECOVER_MAX_TASKS);
    }
}
