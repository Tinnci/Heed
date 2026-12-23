//! Tier 2 high-impact approval token contract.
//!
//! Binds a single-use human approval (`desktop_ui` or `interactive_cli`) to a frozen
//! action, account identifier, payload SHA-256 digest, and expiration timestamp.
//! Untrusted email content and AI/MCP channels cannot mint these tokens.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalAction {
    SmtpSubmit,
    MoveToMailbox,
    SentAppend,
    Expunge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalIssuer {
    DesktopUi,
    InteractiveCli,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalToken {
    pub approval_id: String,
    pub action: ApprovalAction,
    pub account_id: String,
    pub target_digest: String,
    pub issued_by: ApprovalIssuer,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalError {
    Expired,
    ActionMismatch,
    AccountMismatch,
    DigestMismatch,
    EmptyApprovalId,
}

/// Computes the canonical lowercase hex SHA-256 digest for a frozen payload.
pub fn payload_digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Validates that an approval token matches the exact frozen mutation before consumption.
pub fn validate_approval(
    token: &ApprovalToken,
    expected_action: ApprovalAction,
    expected_account: &str,
    expected_digest: &str,
    now_unix_seconds: i64,
) -> Result<(), ApprovalError> {
    if token.approval_id.trim().is_empty() {
        return Err(ApprovalError::EmptyApprovalId);
    }
    if token.expires_at <= now_unix_seconds {
        return Err(ApprovalError::Expired);
    }
    if token.action != expected_action {
        return Err(ApprovalError::ActionMismatch);
    }
    if token.account_id != expected_account {
        return Err(ApprovalError::AccountMismatch);
    }
    if token.target_digest != expected_digest {
        return Err(ApprovalError::DigestMismatch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_token(digest: String) -> ApprovalToken {
        ApprovalToken {
            approval_id: "approval-1".into(),
            action: ApprovalAction::SmtpSubmit,
            account_id: "work".into(),
            target_digest: digest,
            issued_by: ApprovalIssuer::DesktopUi,
            expires_at: 2_000,
        }
    }

    #[test]
    fn accepts_exact_unexpired_binding() {
        let digest = payload_digest(b"frozen-mime-bytes");
        let token = sample_token(digest.clone());
        assert_eq!(
            validate_approval(&token, ApprovalAction::SmtpSubmit, "work", &digest, 1_999),
            Ok(())
        );
    }

    #[test]
    fn rejects_expired_or_mismatched_binding() {
        let digest = payload_digest(b"frozen-mime-bytes");
        let token = sample_token(digest.clone());
        assert_eq!(
            validate_approval(&token, ApprovalAction::SmtpSubmit, "work", &digest, 2_000),
            Err(ApprovalError::Expired)
        );
        assert_eq!(
            validate_approval(
                &token,
                ApprovalAction::MoveToMailbox,
                "work",
                &digest,
                1_000
            ),
            Err(ApprovalError::ActionMismatch)
        );
        assert_eq!(
            validate_approval(
                &token,
                ApprovalAction::SmtpSubmit,
                "personal",
                &digest,
                1_000
            ),
            Err(ApprovalError::AccountMismatch)
        );
        let altered = payload_digest(b"tampered-mime-bytes");
        assert_eq!(
            validate_approval(&token, ApprovalAction::SmtpSubmit, "work", &altered, 1_000),
            Err(ApprovalError::DigestMismatch)
        );
        let mut blank = token;
        blank.approval_id = "   ".into();
        assert_eq!(
            validate_approval(&blank, ApprovalAction::SmtpSubmit, "work", &digest, 1_000),
            Err(ApprovalError::EmptyApprovalId)
        );
    }
}
