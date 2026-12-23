//! Centralized secret-field and URL-userinfo redaction for logs and diagnostics.
//!
//! Mirrors the single-predicate masking pattern (`isSecretSetting`) so CLI output,
//! diagnostics, and logs consistently hide credentials instead of relying on ad-hoc checks.

use serde_json::{Map, Value};

pub const REDACTED_VALUE: &str = "Configured (hidden)";

/// Returns true if a configuration or JSON field name holds credential material.
pub fn is_secret_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "password"
            | "passwd"
            | "secret"
            | "token"
            | "access_token"
            | "refresh_token"
            | "id_token"
            | "authorization"
            | "api_key"
            | "apikey"
            | "cookie"
            | "set-cookie"
            | "credential"
            | "credentials"
            | "heed_imap_password"
            | "heed_control_token"
    ) || lower.ends_with("_password")
        || lower.ends_with("_secret")
        || lower.ends_with("_token")
        || lower.ends_with("_api_key")
}

/// Masks `scheme://user[:pass]@host` userinfo as `scheme://***@host`.
pub fn redact_url_userinfo(raw: &str) -> String {
    let Some(scheme_end) = raw.find("://") else {
        return raw.to_owned();
    };
    let rest_start = scheme_end + 3;
    let rest = &raw[rest_start..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let Some(at_pos) = authority.rfind('@') else {
        return raw.to_owned();
    };
    format!(
        "{}***{}{}",
        &raw[..rest_start],
        &authority[at_pos..],
        &rest[authority_end..]
    )
}

/// Recursively masks secret fields and URL userinfo inside a JSON value.
pub fn redact_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                let redacted = if is_secret_key(k) {
                    match v {
                        Value::Null => Value::Null,
                        Value::String(s) if s.trim().is_empty() => Value::String(String::new()),
                        _ => Value::String(REDACTED_VALUE.to_owned()),
                    }
                } else {
                    redact_json(v)
                };
                out.insert(k.clone(), redacted);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_json).collect()),
        Value::String(text) if text.contains("://") && text.contains('@') => {
            Value::String(redact_url_userinfo(text))
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recognizes_common_secret_field_names() {
        assert!(is_secret_key("password"));
        assert!(is_secret_key("HEED_IMAP_PASSWORD"));
        assert!(is_secret_key("refresh_token"));
        assert!(is_secret_key("smtp_api_key"));
        assert!(!is_secret_key("username"));
        assert!(!is_secret_key("mailbox"));
    }

    #[test]
    fn masks_url_userinfo_without_disturbing_host_or_path() {
        assert_eq!(
            redact_url_userinfo("http://alice:s3cr3t@proxy.local:8080/path?x=1"),
            "http://***@proxy.local:8080/path?x=1"
        );
        assert_eq!(
            redact_url_userinfo("https://user@example.test"),
            "https://***@example.test"
        );
        assert_eq!(
            redact_url_userinfo("https://example.test/no-creds"),
            "https://example.test/no-creds"
        );
        assert_eq!(
            redact_url_userinfo("not-a-url@example.test"),
            "not-a-url@example.test"
        );
    }

    #[test]
    fn redacts_nested_json_values_and_preserves_empty_strings() {
        let input = json!({
            "host": "imap.example.test",
            "password": "my-password",
            "api_key": "",
            "nested": {
                "refresh_token": "rt-xyz",
                "proxy": "http://u:p@127.0.0.1:8080"
            },
            "tags": ["safe", "https://a:b@host.test/ok"]
        });
        let output = redact_json(&input);
        assert_eq!(output["host"], "imap.example.test");
        assert_eq!(output["password"], REDACTED_VALUE);
        assert_eq!(output["api_key"], "");
        assert_eq!(output["nested"]["refresh_token"], REDACTED_VALUE);
        assert_eq!(output["nested"]["proxy"], "http://***@127.0.0.1:8080");
        assert_eq!(output["tags"][0], "safe");
        assert_eq!(output["tags"][1], "https://***@host.test/ok");
    }
}
