//! SMTP submission policy. The durable uncertainty boundary precedes MIME bytes.
use crate::{
    error::CoreError,
    execution::Result,
    model::{StoredSubmission, SubmissionRecord},
    remote_work::RemoteControl,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmissionState {
    Prepared,
    PreDataFailed,
    Unknown,
    Accepted,
    Rejected,
}
impl SubmissionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::PreDataFailed => "pre_data_failed",
            Self::Unknown => "outcome_unknown",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
        }
    }
}
pub trait SmtpStore {
    fn next(&self, account: &str) -> Result<Option<StoredSubmission>>;
    fn transition(
        &self,
        id: &str,
        expected: SubmissionState,
        next: SubmissionState,
        reply: Option<&str>,
    ) -> Result<()>;
    fn receipt(&self, command: &str) -> Result<SubmissionRecord>;
}
pub enum SmtpPreparation {
    Ready,
    Rejected(String),
}
pub enum SmtpOutcome {
    Accepted(String),
    Rejected(String),
    Unknown,
}
pub trait SmtpSession {
    /// Envelope commands and DATA readiness; no message bytes may be sent here.
    fn prepare(&mut self, submission: &StoredSubmission) -> Result<SmtpPreparation>;
    fn send(&mut self, raw: &[u8]) -> Result<SmtpOutcome>;
    fn close(&mut self);
}
pub trait SmtpRemote {
    fn open(&self) -> Result<impl SmtpSession>;
}

pub fn flush_one(
    store: &impl SmtpStore,
    remote: &impl SmtpRemote,
    account: &str,
    control: &RemoteControl,
) -> Result<Option<SubmissionRecord>> {
    control.check()?;
    let Some(submission) = store.next(account)? else {
        return Ok(None);
    };
    if submission.record.account_id != account
        || submission.record.status != SubmissionState::Prepared.as_str()
    {
        return Err(
            CoreError::InvalidArgument("submission identity or state mismatch".into()).into(),
        );
    }
    let mut session = remote.open()?;
    match session.prepare(&submission)? {
        SmtpPreparation::Rejected(code) => store.transition(
            &submission.record.id,
            SubmissionState::Prepared,
            SubmissionState::PreDataFailed,
            Some(&code),
        )?,
        SmtpPreparation::Ready => {
            control.check()?;
            store.transition(
                &submission.record.id,
                SubmissionState::Prepared,
                SubmissionState::Unknown,
                None,
            )?;
            // Cancellation after the durable fence must retain uncertainty, even if
            // it happens before the first byte. Never roll back to prepared.
            if control.check().is_ok() {
                match session.send(&submission.raw_mime) {
                    Ok(SmtpOutcome::Accepted(code)) => store.transition(
                        &submission.record.id,
                        SubmissionState::Unknown,
                        SubmissionState::Accepted,
                        Some(&code),
                    )?,
                    Ok(SmtpOutcome::Rejected(code)) => store.transition(
                        &submission.record.id,
                        SubmissionState::Unknown,
                        SubmissionState::Rejected,
                        Some(&code),
                    )?,
                    Ok(SmtpOutcome::Unknown) | Err(_) => {}
                }
            }
        }
    }
    session.close();
    Ok(Some(store.receipt(&submission.record.command_id)?))
}
