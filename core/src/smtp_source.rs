use std::error::Error;
use std::io;
use std::time::{Duration, SystemTime};

use lettre::message::{Mailbox, header::ContentType};
use lettre::transport::smtp::{
    authentication::{Credentials, Mechanism},
    client::{SmtpConnection, TlsParameters},
    commands::{Data, Mail, Rcpt},
    extension::{ClientId, Extension, MailBodyParameter, MailParameter},
};
use lettre::{Address, Message};
use serde::Deserialize;
use uuid::Uuid;

use crate::db::Database;
use crate::model::{StoredSubmission, SubmissionRecord, SubmitDraft};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmtpTransportMode {
    ImplicitTls,
    StartTls,
    LocalPlaintext,
}

#[derive(Debug, Deserialize)]
pub struct SmtpConfig {
    pub account_id: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub transport: SmtpTransportMode,
}

pub fn build_mime(draft: &SubmitDraft) -> Result<(String, Vec<u8>)> {
    if draft.account_id.is_empty()
        || draft.command_id.is_empty()
        || draft.to.is_empty()
        || draft.to.len() > 100
        || draft.body.len() > 9 * 1024 * 1024
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid draft size or identity",
        )
        .into());
    }
    let from: Address = draft.from.parse()?;
    let message_id = format!("<{}@{}>", Uuid::new_v4(), from.domain());
    let mut builder = Message::builder()
        .from(Mailbox::new(None, from))
        .date(SystemTime::now())
        .message_id(Some(message_id.clone()))
        .subject(&draft.subject)
        .header(ContentType::TEXT_PLAIN);
    for recipient in &draft.to {
        let address: Address = recipient.parse()?;
        builder = builder.to(Mailbox::new(None, address));
    }
    let raw = builder.body(draft.body.clone())?.formatted();
    Ok((message_id, raw))
}

/// Compatibility entry point; policy and transactions live in smtp_service.
pub fn flush_one(
    config: &SmtpConfig,
    password: Option<&str>,
    database: &mut Database,
) -> Result<Option<SubmissionRecord>> {
    let control = crate::remote_work::RemoteControl::new(Duration::from_secs(20));
    Ok(flush_one_controlled(config, password, database, &control)?)
}
pub fn flush_one_controlled(
    config: &SmtpConfig,
    password: Option<&str>,
    database: &mut Database,
    control: &crate::remote_work::RemoteControl,
) -> crate::execution::Result<Option<SubmissionRecord>> {
    let store =
        crate::submission_store::DirectSubmissionStore(std::cell::RefCell::new(database), control);
    crate::smtp_service::flush_one(
        &store,
        &SmtpAdapter {
            config,
            password,
            control,
        },
        &config.account_id,
        control,
    )
}
pub struct SmtpAdapter<'a> {
    pub config: &'a SmtpConfig,
    pub password: Option<&'a str>,
    pub control: &'a crate::remote_work::RemoteControl,
}
struct Session<'a> {
    connection: SmtpConnection,
    control: &'a crate::remote_work::RemoteControl,
}
impl crate::smtp_service::SmtpRemote for SmtpAdapter<'_> {
    fn open(&self) -> crate::execution::Result<impl crate::smtp_service::SmtpSession> {
        self.control.check()?;
        let result: Result<_> = (|| {
            let hello = ClientId::default();
            let timeout = Some(self.control.remaining()?);
            let tls_parameters = match self.config.transport {
                SmtpTransportMode::LocalPlaintext => {
                    if !matches!(self.config.host.as_str(), "localhost" | "127.0.0.1" | "::1") {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "plaintext SMTP is restricted to loopback test servers",
                        )
                        .into());
                    }
                    None
                }
                SmtpTransportMode::ImplicitTls | SmtpTransportMode::StartTls => {
                    Some(TlsParameters::new(self.config.host.clone())?)
                }
            };
            let wrapper = if matches!(self.config.transport, SmtpTransportMode::ImplicitTls) {
                tls_parameters.as_ref()
            } else {
                None
            };
            let mut connection = SmtpConnection::connect(
                (self.config.host.as_str(), self.config.port),
                timeout,
                &hello,
                wrapper,
                None,
            )?;
            if matches!(self.config.transport, SmtpTransportMode::StartTls) {
                connection.starttls(tls_parameters.as_ref().expect("TLS parameters"), &hello)?;
            }
            if !matches!(self.config.transport, SmtpTransportMode::LocalPlaintext)
                && !connection.is_encrypted()
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "SMTP TLS was not established",
                )
                .into());
            }
            if let Some(username) = &self.config.username {
                let password = self
                    .password
                    .ok_or("HEED_SMTP_PASSWORD is required for authenticated SMTP")?;
                connection.auth(
                    &[Mechanism::Plain, Mechanism::Login],
                    &Credentials::new(username.clone(), password.to_owned()),
                )?;
            }

            Ok(Session {
                connection,
                control: self.control,
            })
        })();
        result.map_err(|e| crate::execution::ExecutionError::remote(e, self.control))
    }
}
impl Session<'_> {
    fn budget(&mut self) -> crate::execution::Result<()> {
        let remaining = self.control.remaining()?;
        self.connection
            .set_timeout(Some(remaining))
            .map_err(|e| crate::execution::ExecutionError::remote(e.into(), self.control))
    }
    fn preparation_error(
        &self,
        error: lettre::transport::smtp::Error,
    ) -> crate::execution::Result<crate::smtp_service::SmtpPreparation> {
        if let Some(code) = error.status() {
            Ok(crate::smtp_service::SmtpPreparation::Rejected(
                code.to_string(),
            ))
        } else {
            Err(crate::execution::ExecutionError::remote(
                error.into(),
                self.control,
            ))
        }
    }
}
impl crate::smtp_service::SmtpSession for Session<'_> {
    fn prepare(
        &mut self,
        submission: &StoredSubmission,
    ) -> crate::execution::Result<crate::smtp_service::SmtpPreparation> {
        let result: Result<_> = (|| {
            let from: Address = submission.envelope_from.parse()?;
            let recipients: Vec<Address> = submission
                .recipients
                .iter()
                .map(|r| r.parse())
                .collect::<std::result::Result<_, _>>()?;
            if recipients.is_empty() {
                return Err(crate::error::CoreError::InvalidArgument(
                    "submission has no recipients".into(),
                )
                .into());
            }
            let mut mail_params = Vec::new();
            let non_ascii_addresses = !submission.envelope_from.is_ascii()
                || submission
                    .recipients
                    .iter()
                    .any(|recipient| !recipient.is_ascii());
            if non_ascii_addresses {
                if !self
                    .connection
                    .server_info()
                    .supports_feature(Extension::SmtpUtfEight)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "server does not support SMTPUTF8 addresses",
                    )
                    .into());
                }
                mail_params.push(MailParameter::SmtpUtfEight);
            }
            if !submission.raw_mime.is_ascii() {
                if !self
                    .connection
                    .server_info()
                    .supports_feature(Extension::EightBitMime)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "server does not support 8BITMIME",
                    )
                    .into());
                }
                mail_params.push(MailParameter::Body(MailBodyParameter::EightBitMime));
            }
            Ok((from, recipients, mail_params))
        })();
        let (from, recipients, mail_params) =
            result.map_err(|e| crate::execution::ExecutionError::remote(e, self.control))?;
        self.budget()?;
        if let Err(error) = self.connection.command(Mail::new(Some(from), mail_params)) {
            return self.preparation_error(error);
        }
        for recipient in recipients {
            self.budget()?;
            if let Err(error) = self.connection.command(Rcpt::new(recipient, vec![])) {
                return self.preparation_error(error);
            }
        }
        self.budget()?;
        let ready = match self.connection.command(Data) {
            Ok(reply) => reply,
            Err(error) => return self.preparation_error(error),
        };
        Ok(if ready.code().to_string() == "354" {
            crate::smtp_service::SmtpPreparation::Ready
        } else {
            crate::smtp_service::SmtpPreparation::Rejected(ready.code().to_string())
        })
    }
    fn send(&mut self, raw: &[u8]) -> crate::execution::Result<crate::smtp_service::SmtpOutcome> {
        self.budget()?;
        Ok(match self.connection.message(raw) {
            Ok(reply) if reply.code().to_string().starts_with('2') => {
                crate::smtp_service::SmtpOutcome::Accepted(reply.code().to_string())
            }
            Err(error) if error.status().is_some() => {
                crate::smtp_service::SmtpOutcome::Rejected(error.status().unwrap().to_string())
            }
            _ => crate::smtp_service::SmtpOutcome::Unknown,
        })
    }
    fn close(&mut self) {
        if self.budget().is_ok() {
            let _ = self.connection.quit();
        }
    }
}
