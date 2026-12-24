// Reuse the protocol registry implementation without linking the mail engine into the host.
#[derive(serde::Deserialize)]
pub struct Method {
    pub name: String,
    pub desktop: bool,
}
#[derive(serde::Deserialize)]
pub struct Contract {
    pub max_frame_bytes: usize,
    pub methods: Vec<Method>,
}
pub fn contract() -> &'static Contract {
    static CONTRACT: std::sync::LazyLock<Contract> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("../../../shared/core-protocol.json"))
            .expect("bundled protocol contract")
    });
    &CONTRACT
}

pub fn desktop_allowed(method: &str) -> bool {
    contract()
        .methods
        .iter()
        .any(|entry| entry.name == method && entry.desktop)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_gate_matches_registry_and_denies_privileged_or_unknown_methods() {
        for method in &contract().methods {
            assert_eq!(desktop_allowed(&method.name), method.desktop);
        }
        assert!(desktop_allowed("configure_analysis_model"));
        assert!(desktop_allowed("get_conversation"));
        assert!(desktop_allowed("prepare_submission"));
        assert!(desktop_allowed("get_submission"));
        for method in [
            "export_interactions",
            "list_priority",
            "preview_storage_cleanup",
            "apply_storage_cleanup",
            "unknown",
        ] {
            assert!(!desktop_allowed(method), "{method}");
        }
    }
}
