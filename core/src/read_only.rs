//! Global read-only mail mode (`HEED_READ_ONLY=1`).
//!
//! Read-only mode still allows reading cached messages, searching, listing,
//! and pulling new mail from IMAP via read-only `EXAMINE`.
//! It strictly blocks modifying mail flags/state, moving/deleting mail,
//! and preparing or sending outbound mail.

use std::env;

pub const ENV_VAR: &str = "HEED_READ_ONLY";

pub fn is_enabled() -> bool {
    env::var(ENV_VAR)
        .ok()
        .is_some_and(|value| is_truthy(&value))
}

pub fn is_truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

/// RPC methods forbidden in global read-only mode.
/// Pulling mail (`sync_now`, `fetch_body`) and all reads remain allowed.
pub fn is_blocked_rpc(method: &str) -> bool {
    matches!(
        method,
        "set_seen"
            | "prepare_submission"
            | "flush_smtp"
            | "flush_submissions"
            | "flush_sent"
            | "flush_sent_copy"
            | "reconcile_sent_copy"
            | "move_to_mailbox"
            | "archive_message"
            | "delete_message"
            | "expunge"
    )
}

/// CLI subcommands forbidden in global read-only mode.
/// Pulling mail (`probe-imap`, `sync-imap`, `sync-incremental`, `fetch-body`) remains allowed.
pub fn is_blocked_cli_command(command: &str) -> bool {
    matches!(
        command,
        "prepare-mail" | "flush-seen" | "flush-smtp" | "flush-sent" | "reconcile-sent"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truthy_env_values_enable_read_only() {
        for value in ["1", "true", "TRUE", " yes "] {
            assert!(is_truthy(value), "{value:?} should enable read-only");
        }
        for value in ["", "0", "false", "no", "maybe"] {
            assert!(!is_truthy(value), "{value:?} should not enable read-only");
        }
    }

    #[test]
    fn blocks_mail_mutations_and_sending_while_allowing_fetch_and_reads() {
        for method in [
            "set_seen",
            "prepare_submission",
            "flush_smtp",
            "flush_submissions",
            "flush_sent",
            "flush_sent_copy",
            "reconcile_sent_copy",
            "move_to_mailbox",
            "archive_message",
            "delete_message",
            "expunge",
        ] {
            assert!(is_blocked_rpc(method), "{method} must be blocked");
        }
        for method in [
            "hello",
            "sync_now",
            "fetch_body",
            "list_messages",
            "get_message",
            "search",
            "search_local",
            "search_content",
            "get_sync_status",
            "get_content_manifest",
            "read_document",
            "read_attachment",
            "get_submission",
            "get_operation",
            "get_conversation",
        ] {
            assert!(!is_blocked_rpc(method), "{method} must remain allowed");
        }
    }

    #[test]
    fn blocks_mutating_cli_commands_while_allowing_pull_commands() {
        for cmd in [
            "prepare-mail",
            "flush-seen",
            "flush-smtp",
            "flush-sent",
            "reconcile-sent",
        ] {
            assert!(is_blocked_cli_command(cmd), "{cmd} must be blocked");
        }
        for cmd in [
            "serve",
            "serve-shared",
            "probe-imap",
            "sync-imap",
            "sync-incremental",
            "fetch-body",
        ] {
            assert!(!is_blocked_cli_command(cmd), "{cmd} must remain allowed");
        }
    }
}
