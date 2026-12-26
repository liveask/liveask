use axum::{
    Extension, Json,
    extract::{Path, State, WebSocketUpgrade, ws::WebSocket},
    http::{HeaderMap, HeaderName, StatusCode, header},
    response::{AppendHeaders, Html, IntoResponse},
};
use shared::{EventPasswordResponse, Semver, VersionInfo};
use std::net::IpAddr;
use tracing::instrument;

use crate::{
    GIT_HASH,
    app::SharedApp,
    auth::{self, AuthConfig, OptionalUser},
    error::InternalError,
};

async fn socket_handler(ws: WebSocket, id: String, app: SharedApp) {
    app.push_subscriber(ws, id).await;
}

#[instrument(skip(app, ws))]
pub async fn push_handler(
    ws: WebSocketUpgrade,
    Path(id): Path<String>,
    State(app): State<SharedApp>,
) -> impl IntoResponse {
    tracing::info!("push subscriber: {}", id);

    ws.on_upgrade(|ws| socket_handler(ws, id, app))
}

#[instrument(skip(app))]
pub async fn editlike_handler(
    Path(id): Path<String>,
    State(app): State<SharedApp>,
    Json(payload): Json<shared::EditLike>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("edit like: {}/{}", payload.question_id, id);

    Ok(Json(app.edit_like(id, payload).await?))
}

// skip(payload): AddEvent carries the moderator's email (PII); #[instrument] would
// otherwise record it as a span field and ship it to logs/Sentry
#[instrument(skip(app, payload))]
pub async fn addevent_handler(
    State(app): State<SharedApp>,
    Json(payload): Json<shared::AddEvent>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("create event");

    Ok(Json(app.create_event(payload).await?))
}

#[instrument(skip(app))]
pub async fn addquestion_handler(
    Path(id): Path<String>,
    State(app): State<SharedApp>,
    Json(payload): Json<shared::AddQuestion>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("add question: {} in event:  {}", payload.text, id);

    Ok(Json(app.add_question(id, payload).await?))
}

#[instrument(skip(app, cfg, headers))]
pub async fn getevent_handler(
    Path(id): Path<String>,
    OptionalUser(user): OptionalUser,
    Extension(cfg): Extension<AuthConfig>,
    headers: HeaderMap,
    State(app): State<SharedApp>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("getevent_handler");

    let pwd_grant = auth::pwd_grant_fingerprint(&cfg, &headers, &id);

    Ok(Json(
        app.get_event(id, None, user.is_some(), pwd_grant).await?,
    ))
}

// skip(payload): the request carries the cleartext event password; #[instrument] would
// otherwise record it as a span field and ship it to logs/Sentry (cf. login_handler)
#[instrument(skip(app, cfg, payload))]
pub async fn set_event_password(
    Path(id): Path<String>,
    Extension(cfg): Extension<AuthConfig>,
    State(app): State<SharedApp>,
    Json(payload): Json<shared::EventPasswordRequest>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("set_event_password");

    let response = EventPasswordResponse {
        ok: app.check_event_password(id.clone(), &payload.pwd).await?,
    };

    // on success hand back a grant cookie the browser re-sends on the event fetch
    let mut cookies: Vec<(HeaderName, String)> = Vec::new();
    if response.ok {
        cookies.push((
            header::SET_COOKIE,
            auth::pwd_grant_cookie(&cfg, &id, &payload.pwd)?,
        ));
    }

    Ok((AppendHeaders(cookies), Json(response)))
}

#[instrument(skip(app))]
pub async fn mod_get_event(
    Path((id, secret)): Path<(String, String)>,
    OptionalUser(user): OptionalUser,
    State(app): State<SharedApp>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("mod_get_event");

    //TODO: special response type for mods to add more info
    Ok(Json(
        app.get_event(id, Some(secret), user.is_some(), None)
            .await?,
    ))
}

#[instrument(skip(app))]
pub async fn mod_delete_event(
    Path((id, secret)): Path<(String, String)>,
    State(app): State<SharedApp>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("mod_delete_event");

    Ok(Json(app.delete_event(id, secret).await?))
}

#[instrument(skip(app))]
pub async fn mod_premium_upgrade(
    Path((id, secret)): Path<(String, String)>,
    OptionalUser(user): OptionalUser,
    State(app): State<SharedApp>,
    Json(payload): Json<shared::ModRequestPremium>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("mod_premium_upgrade");

    Ok(Json(
        app.request_premium_upgrade(id, secret, user.is_some(), payload)
            .await?,
    ))
}

#[instrument(skip(app))]
pub async fn mod_premium_capture(
    Path((id, order)): Path<(String, String)>,
    State(app): State<SharedApp>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("mod_premium_capture");

    Ok(Json(app.premium_capture(id, order).await?))
}

#[instrument(skip(app))]
pub async fn mod_get_question(
    Path((id, secret, question_id)): Path<(String, String, i64)>,
    State(app): State<SharedApp>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("mod_get_question");

    Ok(Json(app.get_question(id, Some(secret), question_id).await?))
}

#[instrument(skip(app))]
pub async fn get_question(
    Path((id, question_id)): Path<(String, i64)>,
    State(app): State<SharedApp>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("get_question");

    Ok(Json(app.get_question(id, None, question_id).await?))
}

#[instrument(skip(app))]
pub async fn mod_edit_question(
    Path((id, secret, question_id)): Path<(String, String, i64)>,
    State(app): State<SharedApp>,
    Json(payload): Json<shared::ModQuestion>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("mod_edit_question");

    Ok(Json(
        app.mod_edit_question(id, secret, question_id, payload)
            .await?,
    ))
}

#[instrument(skip(app))]
pub async fn mod_edit_event(
    Path((id, secret)): Path<(String, String)>,
    State(app): State<SharedApp>,
    Json(payload): Json<shared::ModEvent>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("mod_edit_state");

    Ok(Json(app.mod_edit_event(id, secret, payload).await?))
}

// skip(payload): the checkout id grants access to the customer's billing portal
#[instrument(skip(app, payload))]
pub async fn subscription_handler(
    State(app): State<SharedApp>,
    Json(payload): Json<shared::SubscriptionCheckout>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("subscription_handler");

    Ok(Json(app.subscription_checkout(payload).await?))
}

// skip_all: the payload is the subscriber's email (PII)
#[instrument(skip_all)]
pub async fn subscription_recover_handler(
    State(app): State<SharedApp>,
    headers: HeaderMap,
    Json(payload): Json<shared::SubscriptionRecover>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    app.recover_subscription(&payload.email, client_ip(&headers))?;

    Ok(StatusCode::ACCEPTED)
}

/// Only the last entry is set by our load balancer; clients can fake the ones before it.
fn client_ip(headers: &HeaderMap) -> Option<IpAddr> {
    headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()?
        .to_str()
        .ok()?
        .rsplit(',')
        .next()?
        .trim()
        .parse()
        .ok()
}

#[instrument(skip(app))]
pub async fn subscription_url_handler(
    State(app): State<SharedApp>,
) -> std::result::Result<impl IntoResponse, InternalError> {
    tracing::info!("subscription_url_handler");

    let response = app.subscription_url()?;
    Ok(Json(response))
}

#[instrument]
pub async fn ping_handler() -> Html<&'static str> {
    Html("pong")
}

#[instrument]
pub async fn version_handler() -> Json<VersionInfo> {
    Json(VersionInfo {
        // Cargo splits the crate version into these numeric parts for us
        version: Semver {
            major: env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap_or(0),
            minor: env!("CARGO_PKG_VERSION_MINOR").parse().unwrap_or(0),
            patch: env!("CARGO_PKG_VERSION_PATCH").parse().unwrap_or(0),
        },
        git_hash: GIT_HASH.to_owned(),
    })
}

#[cfg(test)]
mod test_db_conflicts {
    use super::*;
    use crate::eventsdb::{ApiEventInfo, EventEntry, EventsDB};
    use crate::payment::Payment;
    use crate::rate_limit::MockRateLimiter;
    use crate::tracking::Tracking;
    use crate::utils::timestamp_now;
    use crate::viewers::MockViewers;
    use crate::{app::App, pubsub::PubSubInMemory};
    use async_trait::async_trait;
    use axum::{
        Router,
        body::Body,
        http::{self, Request, StatusCode},
        routing::post,
    };
    use pretty_assertions::assert_eq;
    use shared::QuestionItem;
    use std::sync::Arc;
    use tower::util::ServiceExt;
    use tower_http::trace::TraceLayer;

    #[derive(Default)]
    pub struct ConflictDB;
    #[async_trait]
    impl EventsDB for ConflictDB {
        async fn get(&self, key: &str) -> crate::eventsdb::Result<EventEntry> {
            tracing::info!("fake db get: {key}");
            Ok(EventEntry {
                event: ApiEventInfo {
                    questions: vec![QuestionItem {
                        id: 1,
                        ..Default::default()
                    }],
                    create_time_unix: timestamp_now(),
                    ..Default::default()
                },
                version: 1,
                ttl: None,
            })
        }
        async fn put(&self, event: EventEntry) -> crate::eventsdb::Result<()> {
            tracing::info!("fake db put: {}", event.event.tokens.public_token);
            Err(crate::eventsdb::Error::Concurrency)
        }
    }

    fn app() -> Router {
        let app = Arc::new(App::new(
            Arc::new(ConflictDB::default()),
            Arc::new(PubSubInMemory::default()),
            Arc::new(MockViewers::new()),
            Arc::new(MockRateLimiter::new()),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        ));

        Router::new()
            .route("/api/event/editlike/:id", post(editlike_handler))
            .layer(TraceLayer::new_for_http())
            .with_state(app)
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_conflicting_database_write() {
        let app = app();

        let response = app
            .oneshot(
                Request::builder()
                    .method(http::Method::POST)
                    .uri("/api/event/editlike/test")
                    .header(http::header::CONTENT_TYPE, mime::APPLICATION_JSON.as_ref())
                    .body(Body::from(
                        serde_json::to_string(&shared::EditLike {
                            like: true,
                            question_id: 1,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CONFLICT);
    }
}

#[cfg(test)]
mod test_db_item_not_found {
    use super::*;
    use crate::{
        app::App,
        auth,
        eventsdb::{EventEntry, EventsDB, InMemoryEventsDB},
        payment::Payment,
        pubsub::PubSubInMemory,
        rate_limit::MockRateLimiter,
        tracking::Tracking,
        viewers::MockViewers,
    };
    use async_trait::async_trait;
    use axum::{
        Extension, Router,
        body::Body,
        http::{self, Request, StatusCode},
        routing::{get, post},
    };
    use axum_test::{TestServer, TestServerConfig};
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use shared::{EventResponseFlags, TEST_EVENT_DESC, TEST_EVENT_NAME};
    use std::sync::Arc;
    use tower::util::ServiceExt;
    use tower_http::trace::TraceLayer;

    #[derive(Default)]
    pub struct ItemNotFoundDB;
    #[async_trait]
    impl EventsDB for ItemNotFoundDB {
        async fn get(&self, _key: &str) -> crate::eventsdb::Result<EventEntry> {
            Err(crate::eventsdb::Error::ItemNotFound)
        }
        async fn put(&self, _event: EventEntry) -> crate::eventsdb::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_db_item_not_found() {
        let router = {
            let app = Arc::new(App::new(
                Arc::new(ItemNotFoundDB::default()),
                Arc::new(PubSubInMemory::default()),
                Arc::new(MockViewers::new()),
                Arc::new(MockRateLimiter::new()),
                Arc::new(Payment::default()),
                Tracking::default(),
                String::new(),
            ));

            let auth = auth::setup_test();

            Router::new()
                .route("/api/event/:id", get(getevent_handler))
                .layer(Extension(auth))
                .layer(TraceLayer::new_for_http())
                .with_state(app.clone())
        };

        let response = router
            .oneshot(
                Request::builder()
                    .method(http::Method::GET)
                    .uri("/api/event/test")
                    .header(http::header::CONTENT_TYPE, mime::APPLICATION_JSON.as_ref())
                    .body(Body::default())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_event_fetch() {
        let (app, router) = {
            let events = Arc::new(InMemoryEventsDB::default());
            let app = Arc::new(App::new(
                events.clone(),
                Arc::new(PubSubInMemory::default()),
                Arc::new(MockViewers::new()),
                Arc::new(MockRateLimiter::new()),
                Arc::new(Payment::default()),
                Tracking::default(),
                String::new(),
            ));
            let auth = auth::setup_test();
            let router = Router::new()
                .route("/api/event/:id", get(getevent_handler))
                .layer(Extension(auth))
                .layer(TraceLayer::new_for_http())
                .with_state(app.clone());
            (app, router)
        };

        let e = app
            .create_event(shared::AddEvent {
                data: shared::EventData {
                    name: TEST_EVENT_NAME.into(),
                    description: TEST_EVENT_DESC.into(),
                    ..Default::default()
                },
                moderator_email: None,
                test: false,
                customer: None,
            })
            .await
            .unwrap();

        let response = router
            .oneshot(
                Request::builder()
                    .method(http::Method::GET)
                    .uri(format!("/api/event/{}", e.tokens.public_token))
                    .header(http::header::CONTENT_TYPE, mime::APPLICATION_JSON.as_ref())
                    .body(Body::default())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn test_event_pwd() {
        let (app, router) = {
            let events = Arc::new(InMemoryEventsDB::default());
            let app = Arc::new(App::new(
                events.clone(),
                Arc::new(PubSubInMemory::default()),
                Arc::new(MockViewers::new()),
                Arc::new(MockRateLimiter::new()),
                Arc::new(Payment::default()),
                Tracking::default(),
                String::new(),
            ));
            let auth = auth::setup_test();
            let router = Router::new()
                .route("/api/event/:id", get(getevent_handler))
                .route("/api/event/:id/pwd", post(set_event_password))
                .layer(Extension(auth))
                .layer(TraceLayer::new_for_http())
                .with_state(app.clone());
            (app, router)
        };

        let e = app
            .create_event(shared::AddEvent {
                data: shared::EventData {
                    name: TEST_EVENT_NAME.into(),
                    description: TEST_EVENT_DESC.into(),
                    ..Default::default()
                },
                moderator_email: None,
                test: false,
                customer: None,
            })
            .await
            .unwrap();

        app.mod_edit_event(
            e.tokens.public_token.clone(),
            e.tokens.moderator_token.clone().unwrap(),
            shared::ModEvent {
                password: Some(shared::EventPassword::Enabled("pwd".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let server = TestServer::new_with_config(
            router,
            TestServerConfig::builder()
                .default_content_type("application/json")
                .save_cookies()
                .expect_success_by_default()
                .build(),
        )
        .unwrap();

        let response: shared::GetEventResponse = server
            .get(&format!("/api/event/{}", e.tokens.public_token))
            .await
            .json();

        assert!(response.flags.contains(EventResponseFlags::WRONG_PASSWORD));

        let res: shared::EventPasswordResponse = server
            .post(&format!("/api/event/{}/pwd", e.tokens.public_token))
            .json(&json!({
                "pwd": "pw",
            }))
            .await
            .json();
        assert!(!res.ok);

        let res: shared::EventPasswordResponse = server
            .post(&format!("/api/event/{}/pwd", e.tokens.public_token))
            .json(&json!({
                "pwd": "pwd",
            }))
            .await
            .json();
        assert!(res.ok);

        let response: shared::GetEventResponse = server
            .get(&format!("/api/event/{}", e.tokens.public_token))
            .await
            .json();

        assert!(!response.flags.contains(EventResponseFlags::WRONG_PASSWORD));
    }
}

#[cfg(test)]
mod test_recover {
    use super::*;
    use crate::{
        app::App, eventsdb::InMemoryEventsDB, payment::Payment, pubsub::PubSubInMemory,
        rate_limit::MockRateLimiter, tracking::Tracking, viewers::MockViewers,
    };
    use axum::{Router, routing::post};
    use axum_test::TestServer;
    use pretty_assertions::assert_eq;
    use std::sync::Arc;

    #[tokio::test]
    async fn test_recover_response_reveals_nothing() {
        let mut limiter = MockRateLimiter::new();
        limiter.expect_allow().returning(|_, _, _| false);

        let app = Arc::new(App::new(
            Arc::new(InMemoryEventsDB::default()),
            Arc::new(PubSubInMemory::default()),
            Arc::new(MockViewers::new()),
            Arc::new(limiter),
            Arc::new(Payment::default()),
            Tracking::default(),
            String::new(),
        ));
        let server = TestServer::new(
            Router::new()
                .route("/recover", post(subscription_recover_handler))
                .with_state(app)
                .into_make_service(),
        )
        .unwrap();

        let recover = |email: &str| {
            server
                .post("/recover")
                .json(&shared::SubscriptionRecover {
                    email: email.into(),
                })
                .expect_failure()
        };

        for invalid in ["", "  ", "nope", "a@b"] {
            assert_eq!(recover(invalid).await.status_code(), 400, "{invalid}");
        }

        let res = server
            .post("/recover")
            .json(&shared::SubscriptionRecover {
                email: " someone@example.com ".into(),
            })
            .await;
        assert_eq!(res.status_code(), 202);
        assert_eq!(res.text(), "");
    }

    #[test]
    fn test_client_ip_uses_last_entry() {
        let mut headers = HeaderMap::new();
        assert_eq!(client_ip(&headers), None);

        headers.append("x-forwarded-for", "6.6.6.6, 1.2.3.4".parse().unwrap());
        assert_eq!(client_ip(&headers), Some([1, 2, 3, 4].into()));

        headers.append("x-forwarded-for", "5.6.7.8".parse().unwrap());
        assert_eq!(client_ip(&headers), Some([5, 6, 7, 8].into()));
    }
}
