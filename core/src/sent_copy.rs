use std::error::Error;
use std::io::{self, Read, Write};

use imap::{Session, types::Flag};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::db::Database;
use crate::imap_source::ImapConfig;
use crate::model::{StoredSubmission, SubmissionRecord};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SentCopyPolicy {
    ManualAppend,
}

#[derive(Debug, Deserialize)]
pub struct SentCopyConfig {
    #[serde(flatten)]
    pub imap: ImapConfig,
    pub sent_copy_policy: SentCopyPolicy,
}

/// Compatibility entry points keep CLI callers on the same application service.
pub fn flush_one(
    config: &SentCopyConfig,
    password: &str,
    database: &mut Database,
) -> Result<Option<SubmissionRecord>> {
    let control = crate::remote_work::RemoteControl::new(crate::remote_work::configured_timeout(
        std::time::Duration::from_secs(20),
    )?);
    Ok(flush_one_controlled(config, password, database, &control)?)
}
pub fn flush_one_controlled(
    config: &SentCopyConfig,
    password: &str,
    database: &mut Database,
    control: &crate::remote_work::RemoteControl,
) -> crate::execution::Result<Option<SubmissionRecord>> {
    let store =
        crate::submission_store::DirectSubmissionStore(std::cell::RefCell::new(database), control);
    crate::sent_service::flush_one(
        &store,
        &SentAdapter {
            config,
            password,
            control,
        },
        &config.imap.account_id,
        control,
    )
}
pub fn reconcile(
    config: &SentCopyConfig,
    password: &str,
    database: &mut Database,
    command_id: &str,
) -> Result<SubmissionRecord> {
    let control = crate::remote_work::RemoteControl::new(crate::remote_work::configured_timeout(
        std::time::Duration::from_secs(20),
    )?);
    let store =
        crate::submission_store::DirectSubmissionStore(std::cell::RefCell::new(database), &control);
    Ok(crate::sent_service::reconcile(
        &store,
        &SentAdapter {
            config,
            password,
            control: &control,
        },
        &config.imap.account_id,
        command_id,
        &control,
    )?)
}
pub struct SentAdapter<'a> {
    pub config: &'a SentCopyConfig,
    pub password: &'a str,
    pub control: &'a crate::remote_work::RemoteControl,
}
struct SentSession<'a> {
    session: Session<imap::Connection>,
    mailbox: &'a str,
    control: &'a crate::remote_work::RemoteControl,
}
impl crate::sent_service::SentRemote for SentAdapter<'_> {
    fn open(&self) -> crate::execution::Result<impl crate::sent_service::SentSession> {
        self.control.check()?;
        let result: Result<_> = (|| {
            let config = &self.config.imap;
            if config.mailbox.is_empty()
                || config.mailbox.contains(['"', '\r', '\n'])
                || config.username.is_empty()
            {
                return Err(crate::error::CoreError::InvalidArgument(
                    "invalid Sent copy configuration".into(),
                )
                .into());
            }
            let client = crate::imap_source::connect_for_commands(
                config,
                crate::imap_source::connection_mode(config)?,
                self.control,
            )?;
            let mut session = client
                .login(&config.username, self.password)
                .map_err(|(e, _)| crate::sync_error::login_failure(e))?;
            crate::imap_identity::identify(&mut session)?;
            session.examine(&config.mailbox)?;
            Ok(SentSession {
                session,
                mailbox: &config.mailbox,
                control: self.control,
            })
        })();
        result.map_err(|e| crate::execution::ExecutionError::remote(e, self.control))
    }
}
impl crate::sent_service::SentSession for SentSession<'_> {
    fn matching(
        &mut self,
        submission: &StoredSubmission,
    ) -> crate::execution::Result<crate::sent_service::SentMatches> {
        matching_copies(&mut self.session, submission)
            .map(|(matching, candidates)| crate::sent_service::SentMatches {
                matching,
                candidates,
            })
            .map_err(|e| crate::execution::ExecutionError::remote(e, self.control))
    }
    fn append(
        &mut self,
        raw: &[u8],
    ) -> crate::execution::Result<crate::sent_service::AppendOutcome> {
        self.control.check()?;
        Ok(
            match self
                .session
                .append(self.mailbox, raw)
                .flag(Flag::Seen)
                .finish()
            {
                Ok(_) => crate::sent_service::AppendOutcome::Saved,
                Err(_) => crate::sent_service::AppendOutcome::Unknown,
            },
        )
    }
    fn close(&mut self) {
        let _ = self.session.logout();
    }
}

fn matching_copies<T: Read + Write>(
    session: &mut Session<T>,
    submission: &StoredSubmission,
) -> Result<(usize, usize)> {
    let query = format!("HEADER Message-ID \"{}\"", submission.record.message_id);
    let uids = session.uid_search(query)?;
    if uids.len() > 20 {
        return Ok((0, uids.len()));
    }
    let mut matches = 0;
    let candidate_count = uids.len();
    for uid in uids {
        let fetched = session.uid_fetch(uid.to_string(), "(UID BODY.PEEK[])")?;
        let raw = fetched
            .iter()
            .find(|message| message.uid == Some(uid))
            .and_then(|message| message.body())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Sent candidate could not be fetched",
                )
            })?;
        if format!("{:x}", Sha256::digest(raw)) == submission.record.mime_sha256 {
            matches += 1;
        }
    }
    Ok((matches, candidate_count))
}
