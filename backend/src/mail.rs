use std::collections::HashMap;

use handlebars::Handlebars;
use tracing::instrument;

use crate::{aws_ses_client, ses};

#[derive(Clone, Debug)]
pub struct MailConfig;

const MAIL_TEMPLATE: &str = include_str!("../mail_template.html.hbs");
const RECOVER_TEMPLATE: &str = include_str!("../recover_template.html.hbs");
const SENDER: &str = "Live-Ask <mail@live-ask.com>";

pub struct Mail {
    pub subject: &'static str,
    pub html: String,
    pub text: String,
}

impl MailConfig {
    pub const fn new() -> Self {
        Self {}
    }

    fn create_mail(
        event_name: &str,
        public_link: &str,
        mod_link: &str,
    ) -> Result<Mail, handlebars::RenderError> {
        let html = Handlebars::new().render_template(
            MAIL_TEMPLATE,
            &HashMap::from([
                ("event_name", event_name),
                ("public_link", public_link),
                ("mod_link", mod_link),
            ]),
        )?;

        let text = format!(
            "Your event \"{event_name}\" is ready\n\n\
            Share this link with your participants:\n{public_link}\n\n\
            Use this link to moderate your event. Keep it private: anyone who has it can moderate.\n{mod_link}\n\n\
            Free events are valid for 7 days, upgrading removes this limit. \
            Any number of people can join, ask questions and vote.\n\n\
            Your Live-Ask team\n"
        );

        Ok(Mail {
            subject: "Your Live-Ask event",
            html,
            text,
        })
    }

    #[instrument(err, skip(self, mod_link))]
    pub async fn send_mail(
        &self,
        event_id: String,
        receiver: String,
        event_name: String,
        public_link: String,
        mod_link: String,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        tracing::info!("mail::send_mail: {event_id}");

        let mail = Self::create_mail(&event_name, &public_link, &mod_link)?;

        let client = aws_ses_client().await?;
        let response = ses::send_message(&client, &[receiver], &mail, SENDER).await?;

        tracing::info!("mail sent response: {:?}", response);

        Ok(())
    }

    fn create_recover_mail(link: &str) -> Result<Mail, handlebars::RenderError> {
        let html = Handlebars::new()
            .render_template(RECOVER_TEMPLATE, &HashMap::from([("link", link)]))?;

        let text = format!(
            "Your Live-Ask subscription link\n\n\
            Use this link to create premium events with your subscription:\n{link}\n\n\
            Keep it private: anyone who has it can create events with your subscription.\n\n\
            If you did not request this email, you can ignore it.\n"
        );

        Ok(Mail {
            subject: "Your Live-Ask subscription link",
            html,
            text,
        })
    }

    // skip_all: receiver and link must stay out of logs
    #[instrument(skip_all)]
    pub async fn send_recover_mail(
        &self,
        receiver: String,
        link: &str,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mail = Self::create_recover_mail(link)?;

        let client = aws_ses_client().await?;
        ses::send_message(&client, &[receiver], &mail, SENDER).await?;

        tracing::info!("recover mail sent");

        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn recover_mail_contains_link() {
        let mail = MailConfig::create_recover_mail("https://site/newevent?customer=cus_1").unwrap();
        // handlebars escapes `=`, mail clients decode it again
        let link = "https://site/newevent?customer&#x3D;cus_1";
        assert!(
            mail.html
                .contains(&format!("<a href=\"{link}\">{link}</a>")),
            "{}",
            mail.html
        );
        assert!(
            mail.text
                .contains("\nhttps://site/newevent?customer=cus_1\n"),
            "{}",
            mail.text
        );
    }

    #[test]
    fn event_mail_contains_name_and_links() {
        let mail = MailConfig::create_mail(
            "Q&A <b>",
            "https://site/event/1",
            "https://site/eventmod/1/2",
        )
        .unwrap();

        // only the html part may be escaped
        assert!(mail.html.contains("Q&amp;A &lt;b&gt;"), "{}", mail.html);
        assert!(mail.text.contains("\"Q&A <b>\""), "{}", mail.text);

        for link in ["https://site/event/1", "https://site/eventmod/1/2"] {
            assert!(
                mail.html
                    .contains(&format!("<a href=\"{link}\">{link}</a>")),
                "{}",
                mail.html
            );
            assert!(mail.text.contains(&format!("\n{link}\n")), "{}", mail.text);
        }
    }
}
