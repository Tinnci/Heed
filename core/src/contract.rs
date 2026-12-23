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
pub fn hello(online: bool) -> Value {
    let contract = contract();
    let capabilities: Vec<_> = contract
        .methods
        .iter()
        .filter(|m| m.name != "hello" && (!m.requires_online || online))
        .map(|m| &m.name)
        .collect();
    json!({"protocol_version":contract.protocol_version,"schema_version":contract.schema_version,
        "core_version":env!("CARGO_PKG_VERSION"),"core_pid":std::process::id(),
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
    fn registry_keeps_frame_budget_and_privileged_desktop_boundary_explicit() {
        let contract = contract();
        assert_eq!(contract.max_frame_bytes, crate::protocol::MAX_FRAME);
        assert!(
            contract
                .supported_schema_versions
                .contains(&contract.schema_version)
        );
        for method in [
            "prepare_submission",
            "get_submission",
            "export_interactions",
        ] {
            assert!(
                !contract
                    .methods
                    .iter()
                    .find(|m| m.name == method)
                    .unwrap()
                    .desktop
            );
        }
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
