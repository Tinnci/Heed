//! SQLite adapter for complete local application commands. Keep every invariant,
//! outbox intent, payload and change-log write inside the existing transaction.
use super::Database;
use crate::{
    application::Result,
    local_application::{LocalCommand as C, LocalOutput as O, LocalStore, PreparedMime, Timestamp},
};
impl LocalStore for Database {
    fn execute(&mut self, command: &C, time: Timestamp, mime: Option<&PreparedMime>) -> Result<O> {
        Ok(match command {
            C::ListMessages(p) => O::Messages(self.list_messages(p.cursor.as_deref(), p.limit)?),
            C::ListPriority(p) => {
                O::Priority(self.list_priority(p.cursor.as_deref(), p.limit, time.seconds)?)
            }
            C::Search(p) => O::Search(self.search(&p.query, p.limit)?),
            C::GetChanges(p) => O::Changes(self.changes_after(p.after_sequence, p.limit)?),
            C::GetSyncStatus(p) => O::Sync(self.get_sync_status(&p.account_id, &p.mailbox)?),
            C::PruneShownEvents(p) => {
                O::Retention(self.prune_shown_events(p.keep_days, time.milliseconds, p.dry_run)?)
            }
            C::ExportInteractions(p) => O::Events(self.export_interactions(
                p.after_sequence,
                p.through_sequence,
                p.limit,
            )?),
            C::RecordInteraction(p) => O::Sequence {
                sequence: self.record_interaction(
                    &p.entry_id,
                    p.kind.as_str(),
                    time.milliseconds,
                )?,
            },
            C::SetSeen(p) => O::Seen(self.queue_set_seen(
                &p.command_id,
                &p.entry_id,
                p.seen,
                time.milliseconds,
            )?),
            C::GetOperation(p) => O::Operation(self.get_operation(&p.command_id)?),
            C::GetEntryOperation(p) => O::Operation(self.get_entry_operation(&p.id)?),
            C::PrepareSubmission(p) => {
                let mime = mime.ok_or(crate::error::CoreError::LocalStoreFailed)?;
                O::Submission(self.prepare_submission(
                    p,
                    &mime.message_id,
                    &mime.bytes,
                    time.milliseconds,
                )?)
            }
            C::GetSubmission(p) => O::OptionalSubmission(self.get_submission(&p.command_id)?),
        })
    }
}
