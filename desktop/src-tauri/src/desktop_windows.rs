use std::path::{Path, PathBuf};
use tauri::utils::config::{Config, WindowConfig};

pub struct SelectedWindow {
    pub config: WindowConfig,
    pub directory: PathBuf,
}

/// Default creation remains untouched. Explicit profiles defer only windows
/// that Tauri would create, preserving all other configuration and permissions.
pub fn defer(config: &mut Config, profile: Option<&Path>) -> Vec<SelectedWindow> {
    let Some(profile) = profile else {
        return Vec::new();
    };
    config
        .app
        .windows
        .iter_mut()
        .filter_map(|window| {
            if !window.create {
                return None;
            }
            let selected = SelectedWindow {
                config: window.clone(),
                directory: crate::profile_directory::webview_directory(profile),
            };
            window.create = false;
            Some(selected)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_explicit_plans_preserve_real_window_configuration() {
        let mut config: Config = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let mut second = config.app.windows[0].clone();
        second.label = "second".into();
        second.width = 870.0;
        let mut manual = second.clone();
        manual.label = "manual".into();
        manual.create = false;
        config.app.windows.extend([second, manual]);
        let before = serde_json::to_value(&config).unwrap();
        assert!(defer(&mut config, None).is_empty());
        assert_eq!(serde_json::to_value(&config).unwrap(), before);
        let original = config.app.windows.clone();
        let profile = std::env::temp_dir().join("Heed windows 资料");
        let selected = defer(&mut config, Some(&profile));
        assert_eq!(selected.len(), 2);
        for (index, selected) in selected.iter().enumerate() {
            assert_eq!(
                serde_json::to_value(&selected.config).unwrap(),
                serde_json::to_value(&original[index]).unwrap()
            );
            assert_eq!(selected.directory, profile.join("webview"));
        }
        assert!(config.app.windows.iter().all(|w| !w.create));
        for window in &mut config.app.windows[..2] {
            window.create = true;
        }
        assert_eq!(serde_json::to_value(&config).unwrap(), before);
    }
}
