// Outgoing mail for password resets and invites. Off unless SMTP_HOST is set.
//
// SMTP_HOST, SMTP_PORT (587), SMTP_USER, SMTP_PASSWORD, SMTP_FROM,
// SMTP_SECURITY = starttls (default) | tls | none

use lettre::{
    message::{header::ContentType, Mailbox},
    transport::smtp::authentication::Credentials,
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
};
use tracing::warn;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

pub fn enabled() -> bool {
    env("SMTP_HOST").is_some() && env("SMTP_FROM").is_some()
}

fn transport() -> Option<AsyncSmtpTransport<Tokio1Executor>> {
    let host = env("SMTP_HOST")?;
    let security = env("SMTP_SECURITY").unwrap_or_else(|| "starttls".into());
    let mut builder = match security.as_str() {
        "tls" => AsyncSmtpTransport::<Tokio1Executor>::relay(&host).ok()?,
        "none" => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&host),
        _ => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host).ok()?,
    };
    if let Some(port) = env("SMTP_PORT").and_then(|p| p.parse().ok()) {
        builder = builder.port(port);
    }
    if let (Some(user), Some(pass)) = (env("SMTP_USER"), env("SMTP_PASSWORD")) {
        builder = builder.credentials(Credentials::new(user, pass));
    }
    Some(builder.build())
}

/// Send a plain-text mail. Returns false when mail is off or sending failed.
pub async fn send(to: &str, subject: &str, body: &str) -> bool {
    let Some(transport) = transport() else {
        return false;
    };
    let Some(from) = env("SMTP_FROM").and_then(|f| f.parse::<Mailbox>().ok()) else {
        warn!("SMTP_FROM is not a valid address");
        return false;
    };
    let Ok(to) = to.parse::<Mailbox>() else {
        return false;
    };
    let Ok(message) = Message::builder()
        .from(from)
        .to(to)
        .subject(subject)
        .header(ContentType::TEXT_PLAIN)
        .body(body.to_string())
    else {
        return false;
    };
    match transport.send(message).await {
        Ok(_) => true,
        Err(error) => {
            warn!("mail not sent: {error}");
            false
        }
    }
}

/// Loose check: something@something.something, no spaces.
pub fn looks_like_email(text: &str) -> bool {
    let text = text.trim();
    text.len() <= 254
        && !text.contains(char::is_whitespace)
        && text.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')
        })
}
