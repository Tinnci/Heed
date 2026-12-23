//! Crash-safe MoveToMailbox / Archive state machine.
//!
//! Mirrors `smtp_service` and `sent_service`: uncertain remote writes transition to
//! `OutcomeUnknown` and require reconciliation before any further mutation.
//! Reconciliation with zero matches never authorizes another `COPY` or `MOVE`.

use crate::imap_source::MoveStrategy;
use crate::imap_sync_proto::quote_imap_mailbox;
use serde::{Deserialize, Serialize};

/// Builds a native RFC 6851 `UID MOVE` wire command with safe mailbox quoting.
pub fn build_native_move_command(uid: u32, dest_mailbox: &str) -> Result<String, &'static str> {
    if uid == 0 {
        return Err("IMAP UID must be >= 1");
    }
    Ok(format!(
        "UID MOVE {uid} {}",
        quote_imap_mailbox(dest_mailbox)?
    ))
}

/// Builds an RFC 3501 `UID COPY` wire command with safe mailbox quoting.
pub fn build_copy_command(uid: u32, dest_mailbox: &str) -> Result<String, &'static str> {
    if uid == 0 {
        return Err("IMAP UID must be >= 1");
    }
    Ok(format!(
        "UID COPY {uid} {}",
        quote_imap_mailbox(dest_mailbox)?
    ))
}

/// Builds an RFC 4315 `UID EXPUNGE` command targeting exactly one UID.
pub fn build_uid_expunge_command(uid: u32) -> Result<String, &'static str> {
    if uid == 0 {
        return Err("IMAP UID must be >= 1");
    }
    Ok(format!("UID EXPUNGE {uid}"))
}

/// Extracts a single destination `CopyTarget` from an RFC 4315 `[COPYUID uv src dst]` response.
pub fn parse_copyuid_response(lines: &[&str]) -> Option<CopyTarget> {
    for line in lines {
        let upper = line.to_ascii_uppercase();
        let Some(pos) = upper.find("[COPYUID ") else {
            continue;
        };
        let rest = &line[pos + 9..];
        let Some(end) = rest.find(']') else {
            continue;
        };
        let mut parts = rest[..end].split_whitespace();
        let (Some(uv_raw), Some(src_raw), Some(dst_raw)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        // Reject multi-UID ranges/lists so ambiguous copies always trigger reconciliation.
        if src_raw.contains(':')
            || src_raw.contains(',')
            || dst_raw.contains(':')
            || dst_raw.contains(',')
            || parts.next().is_some()
        {
            return None;
        }
        let dest_uidvalidity = uv_raw.parse::<u64>().ok()?;
        let dest_uid = dst_raw.parse::<u64>().ok()?;
        if dest_uidvalidity > 0 && dest_uid > 0 {
            return Some(CopyTarget {
                dest_uidvalidity,
                dest_uid,
            });
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyTarget {
    pub dest_uidvalidity: u64,
    pub dest_uid: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MoveState {
    Queued,
    CopyInFlight,
    Copied(CopyTarget),
    DeleteStoreInFlight(CopyTarget),
    ExpungeInFlight(CopyTarget),
    OutcomeUnknown,
    Completed(CopyTarget),
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveAction {
    IssueNativeMove,
    IssueCopy,
    IssueStoreDeleted(CopyTarget),
    IssueUidExpunge(CopyTarget),
    Reconcile,
    RejectUnsupported,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcileObservation {
    /// Destination matched one exact copy and the source UID is still present.
    DestinationMatchedSourcePresent(CopyTarget),
    /// Destination matched one exact copy and the source UID is already gone.
    DestinationMatchedSourceGone(CopyTarget),
    /// Zero matching destination copies found. Does not authorize another COPY/MOVE.
    NoDestinationMatch,
    /// Multiple ambiguous destination matches or unexpected mailbox epoch change.
    AmbiguousOrReset,
}

pub fn next_action(strategy: MoveStrategy, state: &MoveState) -> MoveAction {
    match state {
        MoveState::Queued => match strategy {
            MoveStrategy::NativeMove => MoveAction::IssueNativeMove,
            MoveStrategy::CopyExpungeUidplus => MoveAction::IssueCopy,
            MoveStrategy::Unsupported => MoveAction::RejectUnsupported,
        },
        MoveState::CopyInFlight | MoveState::OutcomeUnknown => MoveAction::Reconcile,
        MoveState::Copied(target) | MoveState::DeleteStoreInFlight(target) => {
            MoveAction::IssueStoreDeleted(*target)
        }
        MoveState::ExpungeInFlight(target) => MoveAction::IssueUidExpunge(*target),
        MoveState::Completed(_) | MoveState::Conflict => MoveAction::Done,
    }
}

/// Records uncertainty before sending a `COPY` or `MOVE` command over the wire.
pub fn begin_copy_or_move(strategy: MoveStrategy, state: &MoveState) -> Option<MoveState> {
    if matches!(state, MoveState::Queued) && !matches!(strategy, MoveStrategy::Unsupported) {
        Some(MoveState::CopyInFlight)
    } else {
        None
    }
}

/// Advances state after a `COPY` response carrying `COPYUID`.
pub fn apply_copy_confirmed(state: &MoveState, target: CopyTarget) -> Option<MoveState> {
    if matches!(state, MoveState::CopyInFlight) {
        Some(MoveState::Copied(target))
    } else {
        None
    }
}

/// Advances state after a native `MOVE` succeeds with a confirmed destination UID.
pub fn apply_native_move_confirmed(state: &MoveState, target: CopyTarget) -> Option<MoveState> {
    if matches!(state, MoveState::CopyInFlight) {
        Some(MoveState::Completed(target))
    } else {
        None
    }
}

/// Records that an in-flight step did not produce a reliable remote outcome.
pub fn mark_outcome_unknown(state: &MoveState) -> MoveState {
    match state {
        MoveState::Completed(_) | MoveState::Conflict => state.clone(),
        _ => MoveState::OutcomeUnknown,
    }
}

/// Returns true when transitioning from `current` to `next` preserves the move state machine.
pub fn is_valid_transition(current: &MoveState, next: &MoveState) -> bool {
    match (current, next) {
        (MoveState::Queued, MoveState::CopyInFlight) => true,
        (MoveState::CopyInFlight, MoveState::Copied(_))
        | (MoveState::CopyInFlight, MoveState::Completed(_))
        | (MoveState::CopyInFlight, MoveState::OutcomeUnknown)
        | (MoveState::CopyInFlight, MoveState::Conflict) => true,
        (MoveState::OutcomeUnknown, MoveState::Copied(_))
        | (MoveState::OutcomeUnknown, MoveState::Completed(_))
        | (MoveState::OutcomeUnknown, MoveState::OutcomeUnknown)
        | (MoveState::OutcomeUnknown, MoveState::Conflict) => true,
        (MoveState::Copied(a), MoveState::DeleteStoreInFlight(b)) => a == b,
        (MoveState::Copied(_), MoveState::OutcomeUnknown)
        | (MoveState::Copied(_), MoveState::Conflict) => true,
        (MoveState::DeleteStoreInFlight(a), MoveState::ExpungeInFlight(b)) => a == b,
        (MoveState::DeleteStoreInFlight(_), MoveState::OutcomeUnknown)
        | (MoveState::DeleteStoreInFlight(_), MoveState::Conflict) => true,
        (MoveState::ExpungeInFlight(a), MoveState::Completed(b)) => a == b,
        (MoveState::ExpungeInFlight(_), MoveState::OutcomeUnknown)
        | (MoveState::ExpungeInFlight(_), MoveState::Conflict) => true,
        _ => false,
    }
}

/// Advances state from `Copied` to `DeleteStoreInFlight` before issuing `UID STORE +FLAGS (\Deleted)`.
pub fn begin_delete_store(state: &MoveState) -> Option<MoveState> {
    match state {
        MoveState::Copied(target) => Some(MoveState::DeleteStoreInFlight(*target)),
        _ => None,
    }
}

/// Advances state from `DeleteStoreInFlight` to `ExpungeInFlight` after `STORE \Deleted` succeeds.
pub fn begin_expunge(state: &MoveState) -> Option<MoveState> {
    match state {
        MoveState::DeleteStoreInFlight(target) => Some(MoveState::ExpungeInFlight(*target)),
        _ => None,
    }
}

/// Advances state from `ExpungeInFlight` to `Completed` after `UID EXPUNGE` succeeds.
pub fn apply_expunge_confirmed(state: &MoveState) -> Option<MoveState> {
    match state {
        MoveState::ExpungeInFlight(target) => Some(MoveState::Completed(*target)),
        _ => None,
    }
}

/// Advances state from a read-only reconciliation observation without creating duplicates.
pub fn apply_reconcile(state: &MoveState, observation: ReconcileObservation) -> MoveState {
    if !matches!(state, MoveState::CopyInFlight | MoveState::OutcomeUnknown) {
        return state.clone();
    }
    match observation {
        ReconcileObservation::DestinationMatchedSourcePresent(target) => MoveState::Copied(target),
        ReconcileObservation::DestinationMatchedSourceGone(target) => MoveState::Completed(target),
        ReconcileObservation::NoDestinationMatch => MoveState::OutcomeUnknown,
        ReconcileObservation::AmbiguousOrReset => MoveState::Conflict,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: CopyTarget = CopyTarget {
        dest_uidvalidity: 42,
        dest_uid: 108,
    };

    #[test]
    fn unsupported_server_refuses_move_and_never_enters_in_flight() {
        assert_eq!(
            next_action(MoveStrategy::Unsupported, &MoveState::Queued),
            MoveAction::RejectUnsupported
        );
        assert_eq!(
            begin_copy_or_move(MoveStrategy::Unsupported, &MoveState::Queued),
            None
        );
    }

    #[test]
    fn native_move_and_uidplus_copy_follow_distinct_paths() {
        assert_eq!(
            next_action(MoveStrategy::NativeMove, &MoveState::Queued),
            MoveAction::IssueNativeMove
        );
        let in_flight = begin_copy_or_move(MoveStrategy::NativeMove, &MoveState::Queued).unwrap();
        assert_eq!(in_flight, MoveState::CopyInFlight);
        let done = apply_native_move_confirmed(&in_flight, TARGET).unwrap();
        assert_eq!(done, MoveState::Completed(TARGET));
        assert_eq!(
            next_action(MoveStrategy::NativeMove, &done),
            MoveAction::Done
        );

        assert_eq!(
            next_action(MoveStrategy::CopyExpungeUidplus, &MoveState::Queued),
            MoveAction::IssueCopy
        );
        let copied = apply_copy_confirmed(&in_flight, TARGET).unwrap();
        assert_eq!(
            next_action(MoveStrategy::CopyExpungeUidplus, &copied),
            MoveAction::IssueStoreDeleted(TARGET)
        );
        let deleting = begin_delete_store(&copied).unwrap();
        assert_eq!(
            next_action(MoveStrategy::CopyExpungeUidplus, &deleting),
            MoveAction::IssueStoreDeleted(TARGET)
        );
        let expunging = begin_expunge(&deleting).unwrap();
        assert_eq!(
            next_action(MoveStrategy::CopyExpungeUidplus, &expunging),
            MoveAction::IssueUidExpunge(TARGET)
        );
        let completed = apply_expunge_confirmed(&expunging).unwrap();
        assert_eq!(completed, MoveState::Completed(TARGET));
        assert_eq!(
            next_action(MoveStrategy::CopyExpungeUidplus, &completed),
            MoveAction::Done
        );
        assert!(is_valid_transition(&copied, &deleting));
        assert!(is_valid_transition(&deleting, &expunging));
        assert!(is_valid_transition(&expunging, &completed));
        assert!(!is_valid_transition(&copied, &completed));
        assert!(!is_valid_transition(
            &deleting,
            &MoveState::ExpungeInFlight(CopyTarget {
                dest_uidvalidity: TARGET.dest_uidvalidity,
                dest_uid: TARGET.dest_uid + 1,
            })
        ));
        assert!(!is_valid_transition(&completed, &MoveState::Queued));
    }

    #[test]
    fn reconciliation_never_reauthorizes_copy_on_zero_matches() {
        let unknown = mark_outcome_unknown(&MoveState::CopyInFlight);
        assert_eq!(
            next_action(MoveStrategy::CopyExpungeUidplus, &unknown),
            MoveAction::Reconcile
        );
        assert_eq!(
            apply_reconcile(&unknown, ReconcileObservation::NoDestinationMatch),
            MoveState::OutcomeUnknown
        );
        assert_eq!(
            apply_reconcile(
                &unknown,
                ReconcileObservation::DestinationMatchedSourcePresent(TARGET)
            ),
            MoveState::Copied(TARGET)
        );
        assert_eq!(
            apply_reconcile(
                &unknown,
                ReconcileObservation::DestinationMatchedSourceGone(TARGET)
            ),
            MoveState::Completed(TARGET)
        );
        assert_eq!(
            apply_reconcile(&unknown, ReconcileObservation::AmbiguousOrReset),
            MoveState::Conflict
        );
    }

    #[test]
    fn builds_safe_move_copy_and_uid_expunge_commands() {
        assert_eq!(
            build_native_move_command(42, "Archive").unwrap(),
            r#"UID MOVE 42 "Archive""#
        );
        assert_eq!(
            build_copy_command(42, r#"2026 "Proj""#).unwrap(),
            r#"UID COPY 42 "2026 \"Proj\"""#
        );
        assert_eq!(build_uid_expunge_command(42).unwrap(), "UID EXPUNGE 42");
        assert!(build_native_move_command(0, "Archive").is_err());
        assert!(build_copy_command(42, "Archive\r\nEXPUNGE").is_err());
        assert!(build_uid_expunge_command(0).is_err());
    }

    #[test]
    fn parses_copyuid_response_target() {
        let target =
            parse_copyuid_response(&["A4 OK [COPYUID 12345 42 900] Move completed"]).unwrap();
        assert_eq!(
            target,
            CopyTarget {
                dest_uidvalidity: 12345,
                dest_uid: 900
            }
        );
        assert!(parse_copyuid_response(&["A4 OK Move completed"]).is_none());
        assert!(parse_copyuid_response(&["A4 OK [COPYUID 0 42 900] invalid"]).is_none());
        assert!(parse_copyuid_response(&["A4 OK [COPYUID 12 42:43 900:901] range"]).is_none());
        assert!(parse_copyuid_response(&["A4 OK [COPYUID 12 42,43 900,901] list"]).is_none());
    }
}
