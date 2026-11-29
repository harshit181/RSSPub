use crate::models::EmailConfig;
use anyhow::{Context, Result};
use lettre::message::header::ContentType;
use lettre::message::{Attachment, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::AsyncSmtpTransport;
use lettre::Tokio1Executor;
use lettre::{Address, AsyncTransport, Message};
use std::env;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::{error, info};
use rusqlite::Connection;
use crate::db;
use uuid::Uuid;

pub fn parse_recipient_list(value: &str, field_name: &str) -> Result<Vec<Address>> {
    let recipients = value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| entry.parse::<Address>())
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("Invalid '{}' email", field_name))?;

    if recipients.is_empty() {
        anyhow::bail!("Missing '{}' email", field_name);
    }

    Ok(recipients)
}

pub fn normalize_recipient_list(value: &str, field_name: &str) -> Result<String> {
    let recipients = parse_recipient_list(value, field_name)?;
    Ok(recipients
        .into_iter()
        .map(|address| address.to_string())
        .collect::<Vec<_>>()
        .join(", "))
}

fn build_epub_message(config: &EmailConfig, filename: &str, filebody: Vec<u8>) -> Result<Message> {
    let content_type = ContentType::parse("application/epub+zip").unwrap();
    let attachment = Attachment::new(String::from(filename)).body(filebody, content_type);

    let from_address = config
        .email_address
        .parse()
        .context("Invalid 'from' email")?;
    let to_addresses = parse_recipient_list(&config.to_email, "to")?;

    let mut builder = Message::builder()
        .date_now()
        .message_id(None)
        .user_agent(format!("RSSPub/{}", env!("CARGO_PKG_VERSION")))
        .from(from_address);

    for address in to_addresses {
        builder = builder.to(address.into());
    }

    builder
        .subject(format!("RSS Digest: {}", filename))
        .multipart(
            MultiPart::mixed()
                .singlepart(
                    SinglePart::builder()
                        .header(ContentType::TEXT_PLAIN)
                        .body(String::from("Here is your requested RSS Digest EPUB.")),
                )
                .singlepart(attachment),
        )
        .context("Failed to build email")
}

fn debug_dump_email(email: &Message) {
    if env::var_os("RSSPUB_DEBUG_EMAIL_DUMP").as_deref() != Some("1".as_ref()) {
        return;
    }

    let dump_path = env::temp_dir().join(format!("rsspub-email-{}.eml", Uuid::new_v4()));
    match fs::write(&dump_path, email.formatted()) {
        Ok(()) => info!("Wrote debug email dump to {}", dump_path.display()),
        Err(err) => error!("Failed to write debug email dump: {}", err),
    }
}

pub async fn send_epub(config: &EmailConfig, epub_path: &Path) -> Result<()> {
    info!("Preparing to send email to {}", config.to_email);

    let smtp_username = if config.smtp_username.trim().is_empty() {
        config.email_address.as_str()
    } else {
        config.smtp_username.as_str()
    };

    let filename = epub_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("digest.epub");

    let filebody = fs::read(epub_path).context("Failed to read EPUB file")?;
    let email = build_epub_message(config, filename, filebody)?;
    debug_dump_email(&email);

    let creds = Credentials::new(smtp_username.to_string(), config.smtp_password.clone());

    info!(
        "Sending email via {}:{}...",
        config.smtp_host, config.smtp_port
    );

    let starttls_mode = env::var("EMAIL_TLS")
        .unwrap_or_else(|_| "starttls".to_string())
        .to_lowercase();

    let mailer: AsyncSmtpTransport<Tokio1Executor> = if starttls_mode == "plaintext" {
        info!("Using plaintext (unencrypted) connection");
        AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&config.smtp_host)
            .port(config.smtp_port)
            .credentials(creds)
            .timeout(Some(Duration::from_mins(3)))
            .build()
    } else if starttls_mode == "relay" {
        info!("STARTTLS disabled via env; using implicit TLS (relay)");
        AsyncSmtpTransport::<Tokio1Executor>::relay(&config.smtp_host)
            .context("Failed to create SMTP transport (implicit TLS)")?
            .port(config.smtp_port)
            .credentials(creds)
            .timeout(Some(Duration::from_mins(3)))
            .build()
    } else {
        info!("Using STARTTLS");
        AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&config.smtp_host)
            .context("Failed to create SMTP transport (STARTTLS)")?
            .port(config.smtp_port)
            .credentials(creds)
            .timeout(Some(Duration::from_mins(3)))
            .build()
    };

    //mailer.send(email).await.context("Failed to send email")?;
    match mailer.send(email).await {
        Ok(_x) => {
            info!("Email sent successfully!");
        }
        Err(y) => {
            error!("Failed to send email: {}", y);
        }
    }

    Ok(())
}

pub async fn check_and_send_email(
    db: Arc<Mutex<Connection>>,
    filename: &String,
    override_to_email: Option<&str>,
) -> Result<()> {
    let send_email = {
        let conn = db.lock().map_err(|_| anyhow::anyhow!("DB lock failed"))?;
        match db::get_email_config(&conn)? {
            Some(config) => config.enable_auto_send,
            None => false,
        }
    };

    if send_email {
        info!("Auto-send enabled. Sending email...");

        let config_opt = {
            let conn = db.lock().map_err(|_| anyhow::anyhow!("DB lock failed"))?;
            db::get_email_config(&conn)?
        };

        if let Some(config) = config_opt {
            let mut config = config;
            if let Some(override_to_email) = override_to_email {
                config.to_email = override_to_email.to_string();
            }
            let epub_path = std::path::Path::new(crate::util::EPUB_OUTPUT_DIR).join(&filename);
            if let Err(e) = send_epub(&config, &epub_path).await {
                error!("Failed to auto-send email: {}", e);
            } else {
                info!("Auto-send email sent successfully.");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{build_epub_message, normalize_recipient_list};
    use crate::models::EmailConfig;

    fn test_email_config() -> EmailConfig {
        EmailConfig {
            smtp_host: "smtp.example.com".to_string(),
            smtp_port: 587,
            smtp_password: "secret".to_string(),
            email_address: "sender@example.com".to_string(),
            smtp_username: "sender@example.com".to_string(),
            to_email: "kindle@example.com".to_string(),
            enable_auto_send: false,
        }
    }

    #[test]
    fn serializes_kindle_friendly_epub_email_headers() {
        let email = build_epub_message(
            &test_email_config(),
            "digest.epub",
            b"dummy epub bytes".to_vec(),
        )
        .expect("message should build");

        let raw = String::from_utf8(email.formatted()).expect("message should serialize as utf-8");

        assert!(
            raw.contains("Date:"),
            "raw message should include Date header"
        );
        assert!(
            raw.contains("Message-ID:"),
            "raw message should include Message-ID header"
        );
        assert!(
            raw.contains(&format!("User-Agent: RSSPub/{}", env!("CARGO_PKG_VERSION"))),
            "raw message should include RSSPub user agent"
        );
        assert!(
            raw.contains("MIME-Version: 1.0"),
            "raw message should include MIME-Version header"
        );
        assert!(
            raw.contains("Content-Type: multipart/mixed"),
            "raw message should be multipart/mixed"
        );
        assert!(
            raw.contains("filename=\"digest.epub\"") || raw.contains("filename=digest.epub"),
            "raw message should include attachment filename"
        );
        assert!(
            raw.contains("application/epub+zip"),
            "raw message should include EPUB content type"
        );
    }

    #[test]
    fn serializes_multiple_recipient_headers() {
        let mut config = test_email_config();
        config.to_email = "kindle@example.com, backup@example.com".to_string();

        let email = build_epub_message(&config, "digest.epub", b"dummy epub bytes".to_vec())
            .expect("message should build");

        let raw = String::from_utf8(email.formatted()).expect("message should serialize as utf-8");

        assert!(raw.contains("To: kindle@example.com, backup@example.com"));
    }

    #[test]
    fn normalizes_recipient_lists() {
        let normalized =
            normalize_recipient_list(" kindle@example.com , , backup@example.com ", "to")
                .expect("recipient list should normalize");

        assert_eq!(normalized, "kindle@example.com, backup@example.com");
    }

    #[test]
    fn rejects_empty_and_invalid_recipient_lists() {
        use super::parse_recipient_list;

        let empty_err = parse_recipient_list(" , , ", "to").unwrap_err();
        assert!(empty_err.to_string().contains("Missing 'to' email"));

        let invalid_err = parse_recipient_list("valid@example.com, not-an-email", "to").unwrap_err();
        assert!(invalid_err.to_string().contains("Invalid 'to' email"));

        assert!(normalize_recipient_list("", "override").is_err());
    }

    #[test]
    fn build_epub_message_rejects_invalid_sender_or_recipient() {
        let mut bad_from = test_email_config();
        bad_from.email_address = "invalid-sender".to_string();
        assert!(build_epub_message(&bad_from, "digest.epub", vec![1, 2, 3]).is_err());

        let mut bad_to = test_email_config();
        bad_to.to_email = "invalid-recipient".to_string();
        assert!(build_epub_message(&bad_to, "digest.epub", vec![1, 2, 3]).is_err());
    }

    #[tokio::test]
    async fn send_epub_errors_when_file_missing() {
        use super::send_epub;
        use std::path::Path;

        let res = send_epub(&test_email_config(), Path::new("/nonexistent/path/digest.epub")).await;
        assert!(res.is_err());
    }

    #[tokio::test]
    async fn check_and_send_email_noops_when_unconfigured_or_disabled() {
        use super::check_and_send_email;
        use crate::db;
        use crate::db::schema_init;
        use std::sync::{Arc, Mutex};

        let conn = schema_init::init_db(":memory:").unwrap();
        let db_arc = Arc::new(Mutex::new(conn));

        // No config in DB
        assert!(check_and_send_email(db_arc.clone(), &"digest.epub".to_string(), None)
            .await
            .is_ok());

        // Auto-send disabled
        {
            let guard = db_arc.lock().unwrap();
            db::save_email_config(&guard, &test_email_config()).unwrap();
        }
        assert!(check_and_send_email(db_arc, &"digest.epub".to_string(), Some("override@example.com"))
            .await
            .is_ok());
    }
}

