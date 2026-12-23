//! Silent auto-update contract, SemVer comparator, and fail-closed safety gates.
//!
//! Actual network fetch and Ed25519 signature verification run behind explicit
//! HTTPS + signing-key configuration so builds without a configured updater key
//! remain strictly fail-closed and never execute unsigned artifacts.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::BTreeMap;

#[allow(dead_code)]
pub const DEFAULT_UPDATE_MANIFEST_URL: &str =
    "https://github.com/Tinnci/Heed/releases/latest/download/latest.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    Stable,
    Rc,
    Dev,
}

impl UpdateChannel {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "rc" => Self::Rc,
            "dev" => Self::Dev,
            _ => Self::Stable,
        }
    }

    pub fn allows_manifest(self, manifest_channel: UpdateChannel) -> bool {
        match self {
            // Stable clients only install stable releases.
            Self::Stable => manifest_channel == Self::Stable,
            // RC clients accept both rc and stable releases.
            Self::Rc => matches!(manifest_channel, Self::Rc | Self::Stable),
            // Dev builds never silently auto-install.
            Self::Dev => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    Disabled,
    Idle,
    Checking,
    Downloading,
    Staged,
    UpToDate,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformAsset {
    pub url: String,
    pub sha256: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateManifest {
    pub version: String,
    pub channel: UpdateChannel,
    #[serde(default)]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    pub platforms: BTreeMap<String, PlatformAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateStatus {
    pub enabled: bool,
    pub phase: UpdatePhase,
    pub current_version: String,
    pub channel: UpdateChannel,
    pub available_version: Option<String>,
    pub error_code: Option<String>,
    pub last_checked_at: Option<u64>,
    pub signing_configured: bool,
    pub silent_apply_on_exit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let (core, pre) = match trimmed.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (trimmed, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        if let Some(ref p) = pre
            && !p
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut ai = a.split('.');
    let mut bi = b.split('.');
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x == y => continue,
            (Some(x), Some(y)) => {
                let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(xn), Ok(yn)) => xn.cmp(&yn),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum UpdateDecision {
    UpToDate,
    Available(PlatformAsset),
    SkippedChannel,
    UnsupportedPlatform,
    InvalidManifest(&'static str),
}

pub fn is_truthy_env(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

pub fn is_auto_update_enabled() -> bool {
    let disabled = std::env::var("HEED_DISABLE_AUTO_UPDATE")
        .ok()
        .is_some_and(|v| is_truthy_env(&v));
    let read_only = std::env::var("HEED_READ_ONLY")
        .ok()
        .is_some_and(|v| is_truthy_env(&v));
    !disabled && !read_only
}

pub fn validate_manifest_url(url: &str) -> Result<(), &'static str> {
    let trimmed = url.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err("update_url_must_be_https");
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("update_url_invalid_authority");
    }
    Ok(())
}

#[allow(dead_code)]
pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> bool {
    let expected = expected_hex.trim();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let digest = Sha256::digest(bytes);
    let mut actual = String::with_capacity(64);
    for byte in digest {
        actual.push_str(&format!("{byte:02x}"));
    }
    actual.eq_ignore_ascii_case(expected)
}

#[allow(dead_code)]
pub fn evaluate_manifest(
    current_version: &str,
    client_channel: UpdateChannel,
    manifest: &UpdateManifest,
    platform_key: &str,
) -> UpdateDecision {
    let Some(current) = SemVer::parse(current_version) else {
        return UpdateDecision::InvalidManifest("invalid_current_version");
    };
    let Some(remote) = SemVer::parse(&manifest.version) else {
        return UpdateDecision::InvalidManifest("invalid_manifest_version");
    };
    if !client_channel.allows_manifest(manifest.channel) {
        return UpdateDecision::SkippedChannel;
    }
    if remote <= current {
        return UpdateDecision::UpToDate;
    }
    let Some(asset) = manifest.platforms.get(platform_key) else {
        return UpdateDecision::UnsupportedPlatform;
    };
    if validate_manifest_url(&asset.url).is_err() {
        return UpdateDecision::InvalidManifest("invalid_asset_url");
    }
    if asset.sha256.trim().len() != 64
        || !asset.sha256.trim().bytes().all(|b| b.is_ascii_hexdigit())
    {
        return UpdateDecision::InvalidManifest("invalid_asset_sha256");
    }
    if asset.signature.trim().is_empty() {
        return UpdateDecision::InvalidManifest("missing_asset_signature");
    }
    UpdateDecision::Available(asset.clone())
}

/// Never silently restart while mail sync, local writes, or outbound submission are active.
#[allow(dead_code)]
pub fn is_safe_to_apply(busy_sync: bool, busy_write: bool, pending_submission: bool) -> bool {
    !busy_sync && !busy_write && !pending_submission
}

#[allow(dead_code)]
pub fn current_platform_key() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "darwin-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "darwin-x86_64"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
    )))]
    {
        "unsupported"
    }
}

pub fn initial_status(current_version: &str) -> UpdateStatus {
    let channel = std::env::var("HEED_UPDATE_CHANNEL")
        .ok()
        .map_or(UpdateChannel::Stable, |v| UpdateChannel::parse(&v));
    let signing_configured = std::env::var("HEED_UPDATE_PUBKEY")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    let enabled = is_auto_update_enabled() && signing_configured;
    let phase = if !is_auto_update_enabled() || !signing_configured {
        UpdatePhase::Disabled
    } else {
        UpdatePhase::Idle
    };
    let error_code = if let Ok(url) = std::env::var("HEED_UPDATE_URL")
        && validate_manifest_url(&url).is_err()
    {
        Some("update_url_must_be_https".to_string())
    } else {
        None
    };
    UpdateStatus {
        enabled,
        phase: if error_code.is_some() {
            UpdatePhase::Error
        } else {
            phase
        },
        current_version: current_version.to_string(),
        channel,
        available_version: None,
        error_code,
        last_checked_at: None,
        signing_configured,
        silent_apply_on_exit: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest(version: &str, channel: UpdateChannel) -> UpdateManifest {
        let mut platforms = BTreeMap::new();
        platforms.insert(
            "linux-x86_64".into(),
            PlatformAsset {
                url: "https://github.com/Tinnci/Heed/releases/download/v0.2.0/heed.AppImage".into(),
                sha256: "a".repeat(64),
                signature: "base64-sig".into(),
            },
        );
        UpdateManifest {
            version: version.into(),
            channel,
            pub_date: None,
            notes: None,
            platforms,
        }
    }

    #[test]
    fn semver_orders_prerelease_before_stable() {
        let rc1 = SemVer::parse("0.2.0-rc.1").unwrap();
        let rc2 = SemVer::parse("0.2.0-rc.2").unwrap();
        let rc10 = SemVer::parse("0.2.0-rc.10").unwrap();
        let stable = SemVer::parse("v0.2.0").unwrap();
        assert!(rc1 < rc2);
        assert!(rc2 < rc10);
        assert!(rc10 < stable);
    }

    #[test]
    fn channel_policy_and_manifest_validation_fail_closed() {
        let stable = sample_manifest("0.2.0", UpdateChannel::Stable);
        let rc = sample_manifest("0.2.0-rc.1", UpdateChannel::Rc);
        assert_eq!(
            evaluate_manifest("0.1.0", UpdateChannel::Stable, &rc, "linux-x86_64"),
            UpdateDecision::SkippedChannel
        );
        assert!(matches!(
            evaluate_manifest("0.1.0", UpdateChannel::Rc, &rc, "linux-x86_64"),
            UpdateDecision::Available(_)
        ));
        assert!(matches!(
            evaluate_manifest("0.1.0", UpdateChannel::Stable, &stable, "linux-x86_64"),
            UpdateDecision::Available(_)
        ));
        assert_eq!(
            evaluate_manifest("0.1.0", UpdateChannel::Dev, &stable, "linux-x86_64"),
            UpdateDecision::SkippedChannel
        );
        assert_eq!(
            evaluate_manifest("0.2.0", UpdateChannel::Stable, &stable, "linux-x86_64"),
            UpdateDecision::UpToDate
        );

        let mut unsigned = sample_manifest("0.2.0", UpdateChannel::Stable);
        unsigned
            .platforms
            .get_mut("linux-x86_64")
            .unwrap()
            .signature = "".into();
        assert_eq!(
            evaluate_manifest("0.1.0", UpdateChannel::Stable, &unsigned, "linux-x86_64"),
            UpdateDecision::InvalidManifest("missing_asset_signature")
        );
    }

    #[test]
    fn url_sha256_and_apply_safety_guards() {
        assert!(validate_manifest_url(DEFAULT_UPDATE_MANIFEST_URL).is_ok());
        assert!(validate_manifest_url("http://example.test/latest.json").is_err());
        assert!(validate_manifest_url("https://user:pass@example.test/latest.json").is_err());

        let bytes = b"heed-update-payload";
        let digest = format!("{:x}", Sha256::digest(bytes));
        assert!(verify_sha256(bytes, &digest));
        assert!(!verify_sha256(b"tampered", &digest));
        assert!(!verify_sha256(bytes, "short"));

        assert!(is_safe_to_apply(false, false, false));
        assert!(!is_safe_to_apply(true, false, false));
        assert!(!is_safe_to_apply(false, true, false));
        assert!(!is_safe_to_apply(false, false, true));
    }
}
