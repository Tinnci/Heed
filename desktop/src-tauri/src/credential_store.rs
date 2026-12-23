//! Scoped, versioned credential storage backed by the OS keyring.
//!
//! Improvements over raw `(service, account_id)` plaintext strings:
//! 1. Keys are scoped by canonical profile directory, account ID, and protocol (`imap`/`smtp`)
//!    so two profiles sharing an account name cannot overwrite each other.
//! 2. Values use a versioned JSON envelope (`version = 1`, `kind = "password"` or `"oauth2"`)
//!    while still accepting legacy plaintext passwords on read.
//! 3. Lookup errors distinguish `Missing`, `LockedOrUnavailable`, and `AccessDenied` instead of
//!    silently collapsing every failure into `online = false`.
//! 4. Secrets are wrapped in `SecretString`, which zeroes heap bytes on drop.

use std::path::Path;
use std::sync::atomic::{Ordering, compiler_fence};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const CREDENTIAL_SERVICE: &str = "dev.heed.mail.imap";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialProtocol {
    Imap,
    #[allow(dead_code)]
    Smtp,
}

impl CredentialProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Imap => "imap",
            Self::Smtp => "smtp",
        }
    }
}

/// Heap string whose bytes are overwritten with zeroes on drop.
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretString(<redacted>)")
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        // SAFETY: we own the String's backing allocation exclusively during Drop.
        let bytes = unsafe { self.0.as_bytes_mut() };
        for byte in bytes {
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
        compiler_fence(Ordering::SeqCst);
        self.0.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CredentialPayload {
    Password {
        secret: String,
    },
    #[serde(rename = "oauth2")]
    OAuth2 {
        refresh_token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        access_token: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at: Option<i64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        scope: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialEnvelope {
    pub version: u32,
    #[serde(flatten)]
    pub payload: CredentialPayload,
}

impl CredentialEnvelope {
    pub fn password(secret: &str) -> Self {
        Self {
            version: 1,
            payload: CredentialPayload::Password {
                secret: secret.to_owned(),
            },
        }
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|_| "failed to encode credential envelope".to_owned())
    }

    /// Accepts either a v1 JSON envelope or a legacy raw password string.
    pub fn parse_or_legacy(raw: &str) -> Result<Self, String> {
        if raw.trim_start().starts_with('{')
            && let Ok(envelope) = serde_json::from_str::<Self>(raw)
        {
            if envelope.version != 1 {
                return Err(format!(
                    "unsupported credential envelope version {}",
                    envelope.version
                ));
            }
            return Ok(envelope);
        }
        Ok(Self::password(raw))
    }

    pub fn into_password_secret(self) -> Option<SecretString> {
        match self.payload {
            CredentialPayload::Password { secret } => Some(SecretString::new(secret)),
            CredentialPayload::OAuth2 { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialError {
    Missing,
    LockedOrUnavailable,
    AccessDenied,
    InvalidFormat(String),
    Backend(String),
}

impl CredentialError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Missing => "credential_missing",
            Self::LockedOrUnavailable => "credential_locked_or_unavailable",
            Self::AccessDenied => "credential_access_denied",
            Self::InvalidFormat(_) => "credential_invalid_format",
            Self::Backend(_) => "credential_backend_error",
        }
    }

    fn from_keyring(error: keyring::Error) -> Self {
        match error {
            keyring::Error::NoEntry => Self::Missing,
            keyring::Error::NoStorageAccess(_) => Self::LockedOrUnavailable,
            keyring::Error::PlatformFailure(_) => Self::LockedOrUnavailable,
            keyring::Error::BadEncoding(_) => Self::InvalidFormat("bad keyring encoding".into()),
            other => {
                let text = other.to_string().to_ascii_lowercase();
                if text.contains("denied") || text.contains("permission") {
                    Self::AccessDenied
                } else if text.contains("locked") || text.contains("unavailable") {
                    Self::LockedOrUnavailable
                } else {
                    Self::Backend("credential manager error".into())
                }
            }
        }
    }
}

/// Computes a deterministic key scoped to `(profile_dir, protocol, account_id)`.
pub fn scoped_key(profile_dir: &Path, account_id: &str, protocol: CredentialProtocol) -> String {
    let canonical =
        std::fs::canonicalize(profile_dir).unwrap_or_else(|_| profile_dir.to_path_buf());
    let profile_hash = format!(
        "{:x}",
        Sha256::digest(canonical.to_string_lossy().as_bytes())
    );
    let account_hash = format!("{:x}", Sha256::digest(account_id.as_bytes()));
    format!(
        "v1:{}:{}:{}",
        &profile_hash[..24],
        protocol.as_str(),
        &account_hash[..24]
    )
}

pub fn store_password_scoped(
    profile_dir: &Path,
    account_id: &str,
    protocol: CredentialProtocol,
    password: &str,
) -> Result<(), String> {
    let key = scoped_key(profile_dir, account_id, protocol);
    let encoded = CredentialEnvelope::password(password).to_json()?;
    keyring::Entry::new(CREDENTIAL_SERVICE, &key)
        .map_err(|_| "credential manager is unavailable".to_owned())?
        .set_password(&encoded)
        .map_err(|_| "credential manager could not save the password".to_owned())
}

/// Reads the scoped key first, falling back to the legacy bare `account_id` key on `Missing`.
pub fn read_password_with_fallback(
    profile_dir: &Path,
    account_id: &str,
    protocol: CredentialProtocol,
) -> Result<SecretString, CredentialError> {
    let key = scoped_key(profile_dir, account_id, protocol);
    let raw = match read_entry(&key) {
        Ok(value) => value,
        Err(CredentialError::Missing) => read_entry(account_id)?,
        Err(error) => return Err(error),
    };
    let envelope =
        CredentialEnvelope::parse_or_legacy(&raw).map_err(CredentialError::InvalidFormat)?;
    envelope
        .into_password_secret()
        .ok_or_else(|| CredentialError::InvalidFormat("credential is not a password".into()))
}

#[allow(dead_code)]
pub fn delete_password_scoped(
    profile_dir: &Path,
    account_id: &str,
    protocol: CredentialProtocol,
) -> Result<(), CredentialError> {
    let key = scoped_key(profile_dir, account_id, protocol);
    let entry =
        keyring::Entry::new(CREDENTIAL_SERVICE, &key).map_err(CredentialError::from_keyring)?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(CredentialError::from_keyring(error)),
    }
}

fn read_entry(key: &str) -> Result<String, CredentialError> {
    let entry =
        keyring::Entry::new(CREDENTIAL_SERVICE, key).map_err(CredentialError::from_keyring)?;
    entry.get_password().map_err(CredentialError::from_keyring)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_key_isolates_profile_protocol_and_account() {
        let p1 = Path::new("/tmp/heed-profile-a");
        let p2 = Path::new("/tmp/heed-profile-b");
        let a = scoped_key(p1, "work", CredentialProtocol::Imap);
        let b = scoped_key(p2, "work", CredentialProtocol::Imap);
        let c = scoped_key(p1, "work", CredentialProtocol::Smtp);
        let d = scoped_key(p1, "personal", CredentialProtocol::Imap);
        assert!(a.starts_with("v1:"));
        assert_eq!(a, scoped_key(p1, "work", CredentialProtocol::Imap));
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
    }

    #[test]
    fn envelope_round_trips_password_and_accepts_legacy_plaintext() {
        let encoded = CredentialEnvelope::password("s3cr3t").to_json().unwrap();
        let decoded = CredentialEnvelope::parse_or_legacy(&encoded).unwrap();
        assert_eq!(decoded.into_password_secret().unwrap().expose(), "s3cr3t");

        let legacy = CredentialEnvelope::parse_or_legacy("legacy-plain").unwrap();
        assert_eq!(
            legacy.into_password_secret().unwrap().expose(),
            "legacy-plain"
        );

        let future =
            CredentialEnvelope::parse_or_legacy(r#"{"version":2,"kind":"password","secret":"x"}"#);
        assert!(future.is_err());
    }

    #[test]
    fn oauth2_envelope_parses_cleanly_for_future_auth() {
        let raw = r#"{"version":1,"kind":"oauth2","refresh_token":"rt-1","scope":["imap"]}"#;
        let envelope = CredentialEnvelope::parse_or_legacy(raw).unwrap();
        assert!(matches!(envelope.payload, CredentialPayload::OAuth2 { .. }));
        assert!(envelope.into_password_secret().is_none());
    }

    #[test]
    fn secret_string_redacts_debug_output() {
        let secret = SecretString::new("top-secret-password".into());
        assert!(!format!("{secret:?}").contains("top-secret-password"));
    }
}
