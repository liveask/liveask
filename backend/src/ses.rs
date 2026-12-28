use aws_sdk_ses::{
    operation::send_email::SendEmailOutput,
    types::{Body, Content, Destination, Message},
};

use crate::mail::Mail;

pub async fn send_message(
    client: &aws_sdk_ses::Client,
    to: &[String],
    mail: &Mail,
    sender: &str,
) -> std::result::Result<SendEmailOutput, Box<dyn std::error::Error + Send + Sync>> {
    let dest = Destination::builder()
        .set_to_addresses(Some(to.into()))
        .build();

    let content = |data: &str| Content::builder().data(data).charset("UTF-8").build();
    let body = Body::builder()
        .text(content(&mail.text)?)
        .html(content(&mail.html)?)
        .build();

    let msg = Message::builder()
        .subject(content(mail.subject)?)
        .body(body)
        .build();

    let output = client
        .send_email()
        .destination(dest)
        .message(msg)
        .source(sender)
        .send()
        .await?;

    Ok(output)
}
