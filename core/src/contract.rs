//! Capability and framing registry shared by Rust core, desktop host and Python CLI.
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Deserialize)]
pub struct Method {
    pub name: String,
    pub desktop: bool,
    pub requires_online: bool,
    pub application_read: bool,
    #[serde(default)]
    pub content_read: bool,
    #[serde(default)]
    pub application_local: bool,
}
#[derive(Deserialize)]
pub struct ProtocolContract {
    pub protocol_version: u32,
    pub schema_version: u32,
    pub supported_schema_versions: Vec<u32>,
    pub agent_read_version: String,
    pub max_frame_bytes: usize,
    pub methods: Vec<Method>,
}
pub fn contract() -> &'static ProtocolContract {
    static CONTRACT: LazyLock<ProtocolContract> = LazyLock::new(|| {
        serde_json::from_str(include_str!("../../shared/core-protocol.json"))
            .expect("bundled core protocol contract")
    });
    &CONTRACT
}
pub fn application_read(method: &str) -> bool {
    contract()
        .methods
        .iter()
        .any(|m| m.name == method && m.application_read)
}
pub fn content_read(method: &str) -> bool {
    contract()
        .methods
        .iter()
        .any(|m| m.name == method && m.content_read)
}
pub fn application_local(method: &str) -> bool {
    contract()
        .methods
        .iter()
        .any(|m| m.name == method && m.application_local)
}
pub fn format_display_version(
    pkg_version: &str,
    sha: &str,
    distance: Option<u64>,
    dirty: bool,
    channel: &str,
) -> String {
    let sha_part = if dirty {
        format!("{sha}-dirty")
    } else {
        sha.to_string()
    };
    let label = match channel {
        "stable" | "rc" if !dirty && distance.unwrap_or(0) == 0 => pkg_version.to_string(),
        "rc" => {
            if let Some(d) = distance.filter(|&d| d > 0) {
                return format!("{pkg_version} (+{d} · {sha_part})");
            }
            pkg_version.to_string()
        }
        _ => {
            let base = if pkg_version.contains('-') {
                pkg_version.to_string()
            } else {
                format!("{pkg_version}-dev")
            };
            if let Some(d) = distance.filter(|&d| d > 0) {
                return format!("{base} (+{d} · {sha_part})");
            }
            return format!("{base} ({sha_part})");
        }
    };
    format!("{label} ({sha_part})")
}
pub fn build_info() -> Value {
    let pkg_version = env!("CARGO_PKG_VERSION");
    let sha = option_env!("HEED_BUILD_SHA").unwrap_or("unknown");
    let distance = option_env!("HEED_BUILD_DISTANCE").and_then(|s| s.parse::<u64>().ok());
    let dirty = option_env!("HEED_BUILD_DIRTY").is_some_and(|s| s == "true");
    let channel = option_env!("HEED_BUILD_CHANNEL").unwrap_or("dev");
    let display = format_display_version(pkg_version, sha, distance, dirty, channel);
    json!({
        "sha": sha,
        "distance": distance,
        "dirty": dirty,
        "channel": channel,
        "display": display,
    })
}
pub fn hello(online: bool) -> Value {
    let contract = contract();
    let capabilities: Vec<_> = contract
        .methods
        .iter()
        .filter(|m| m.name != "hello" && (!m.requires_online || online))
        .map(|m| &m.name)
        .collect();
    json!({"protocol_version":contract.protocol_version,"schema_version":contract.schema_version,
        "core_version":env!("CARGO_PKG_VERSION"),"build":build_info(),"core_pid":std::process::id(),
        "read_only":crate::read_only::is_enabled(),
        "agent_read_version":contract.agent_read_version,"max_response_bytes":contract.max_frame_bytes,
        "capabilities":capabilities,"content_features":{"pdf_supported_platform":crate::worker_sandbox::supported(),"pdf_requires_confinement":true,
        "office_supported_platform":crate::worker_sandbox::supported(),"office_requires_confinement":true,
        "office_formats":["docx","xlsx","pptx"],"office_max_bytes":8*1024*1024,"office_max_sections":100,
        "pdf_max_bytes":8*1024*1024,"pdf_max_pages":100,"parser_version":crate::content::PARSER_VERSION,
        "parser_wall_seconds":crate::parse_worker::WALL_TIME.as_secs(),"max_documents":512}})
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats_display_version_across_channels() {
        assert_eq!(
            format_display_version("0.1.0", "fc12d96", Some(0), false, "stable"),
            "0.1.0 (fc12d96)"
        );
        assert_eq!(
            format_display_version("0.2.0-rc.1", "abc1234", Some(0), false, "rc"),
            "0.2.0-rc.1 (abc1234)"
        );
        assert_eq!(
            format_display_version("0.2.0-rc.1", "abc1234", Some(3), false, "rc"),
            "0.2.0-rc.1 (+3 · abc1234)"
        );
        assert_eq!(
            format_display_version("0.1.0", "def5678", Some(5), true, "dev"),
            "0.1.0-dev (+5 · def5678-dirty)"
        );
        assert_eq!(
            format_display_version("0.1.0", "unknown", None, false, "dev"),
            "0.1.0-dev (unknown)"
        );
    }
    #[test]
    fn registry_keeps_frame_budget_and_privileged_desktop_boundary_explicit() {
        let contract = contract();
        assert_eq!(contract.max_frame_bytes, crate::protocol::MAX_FRAME);
        assert!(
            contract
                .supported_schema_versions
                .contains(&contract.schema_version)
        );
        for method in ["prepare_submission", "get_submission"] {
            assert!(
                contract
                    .methods
                    .iter()
                    .find(|m| m.name == method)
                    .unwrap()
                    .desktop
            );
        }
        assert!(
            !contract
                .methods
                .iter()
                .find(|m| m.name == "export_interactions")
                .unwrap()
                .desktop
        );
        assert!(
            hello(false)["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m != "fetch_body" && m != "sync_now" && m != "cancel_remote_work")
        );
        let db = crate::db::Database::in_memory().unwrap();
        let service = crate::application::ReadService::new(&db);
        for method in contract.methods.iter().filter(|m| m.application_read) {
            if let Err(error) = service.dispatch(&method.name, &json!({})) {
                assert_ne!(error.to_string(), "unknown read use case");
            }
        }
    }
}
