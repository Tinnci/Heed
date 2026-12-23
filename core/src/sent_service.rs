//! Sent-copy policy. Reconciliation never authorizes APPEND.
use crate::{
    error::CoreError,
    execution::Result,
    model::{StoredSubmission, SubmissionRecord},
    remote_work::RemoteControl,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SentCopyState {
    NotStarted,
    Unknown,
    Saved,
    Conflict,
}
impl SentCopyState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotStarted => "not_started",
            Self::Unknown => "outcome_unknown",
            Self::Saved => "saved",
            Self::Conflict => "conflict",
        }
    }
}
pub trait SentCopyStore {
    fn next(&self, account: &str) -> Result<Option<StoredSubmission>>;
    fn uncertain(&self, command: &str) -> Result<StoredSubmission>;
    fn transition(&self, id: &str, expected: SentCopyState, next: SentCopyState) -> Result<()>;
    fn receipt(&self, command: &str) -> Result<SubmissionRecord>;
}
pub struct SentMatches {
    pub matching: usize,
    pub candidates: usize,
}
pub enum AppendOutcome {
    Saved,
    Unknown,
}
pub trait SentSession {
    fn matching(&mut self, submission: &StoredSubmission) -> Result<SentMatches>;
    fn append(&mut self, raw: &[u8]) -> Result<AppendOutcome>;
    fn close(&mut self);
}
pub trait SentRemote {
    fn open(&self) -> Result<impl SentSession>;
}
pub fn flush_one(
    store: &impl SentCopyStore,
    remote: &impl SentRemote,
    account: &str,
    control: &RemoteControl,
) -> Result<Option<SubmissionRecord>> {
    control.check()?;
    let Some(submission) = store.next(account)? else {
        return Ok(None);
    };
    save(
        store,
        remote,
        account,
        control,
        submission,
        SentCopyState::NotStarted,
    )
    .map(Some)
}
pub fn reconcile(
    store: &impl SentCopyStore,
    remote: &impl SentRemote,
    account: &str,
    command: &str,
    control: &RemoteControl,
) -> Result<SubmissionRecord> {
    control.check()?;
    let submission = store.uncertain(command)?;
    save(
        store,
        remote,
        account,
        control,
        submission,
        SentCopyState::Unknown,
    )
}
fn save(
    store: &impl SentCopyStore,
    remote: &impl SentRemote,
    account: &str,
    control: &RemoteControl,
    submission: StoredSubmission,
    expected: SentCopyState,
) -> Result<SubmissionRecord> {
    if submission.record.account_id != account
        || submission.record.status != "accepted"
        || submission.record.sent_copy_status != expected.as_str()
        || !submission.record.message_id.is_ascii()
        || submission.record.message_id.contains(['"', '\r', '\n'])
    {
        return Err(
            CoreError::InvalidArgument("invalid Sent copy identity or state".into()).into(),
        );
    }
    let mut session = remote.open()?;
    let matches = session.matching(&submission)?;
    if matches.matching == 1 && matches.candidates == 1 {
        store.transition(&submission.record.id, expected, SentCopyState::Saved)?;
    } else if matches.matching > 1 || matches.candidates > 0 {
        store.transition(&submission.record.id, expected, SentCopyState::Conflict)?;
    } else if expected == SentCopyState::NotStarted {
        control.check()?;
        store.transition(&submission.record.id, expected, SentCopyState::Unknown)?;
        if control.check().is_ok()
            && matches!(
                session.append(&submission.raw_mime),
                Ok(AppendOutcome::Saved)
            )
        {
            store.transition(
                &submission.record.id,
                SentCopyState::Unknown,
                SentCopyState::Saved,
            )?;
        }
    }
    session.close();
    store.receipt(&submission.record.command_id)
}
