use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Validate before starting Tauri: an invalid override must never open the
/// default profile. Do not change the process cwd or expand shell expressions.
pub fn parse(value: Option<OsString>) -> Result<Option<PathBuf>, &'static str> {
    let Some(value) = value else {
        return Ok(None);
    };
    if !cfg!(any(target_os = "linux", target_os = "windows")) {
        return Err("HEED_PROFILE_DIR is supported only on Linux and Windows");
    }
    let path = PathBuf::from(value);
    if path.to_str().is_none() {
        return Err("HEED_PROFILE_DIR must contain valid Unicode");
    }
    if !path.is_absolute() {
        return Err("HEED_PROFILE_DIR must be a nonempty absolute path");
    }
    Ok(Some(path))
}

pub fn webview_directory(profile: &Path) -> PathBuf {
    profile.join("webview")
}

/// Create missing directories privately; never chmod pre-existing directories.
/// Preflight WebView too, before starting any writable sidecar.
pub fn prepare(profile: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(profile)?;
    builder.create(webview_directory(profile))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn new_directories_are_private_and_existing_permissions_unchanged() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!(
            "heed-path-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let selected = root.join("new/profile");
        prepare(&selected).unwrap();
        assert_eq!(
            std::fs::metadata(&selected).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(webview_directory(&selected))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        prepare(&root).unwrap();
        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o755
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn absent_override_keeps_default_selection() {
        assert_eq!(parse(None), Ok(None));
    }

    #[test]
    fn invalid_override_cannot_fall_back_to_default() {
        for value in ["", "relative", ".", "..", "../profile", "~/profile"] {
            assert!(parse(Some(value.into())).is_err(), "{value}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_non_utf8_instead_of_changing_the_core_path() {
        use std::os::unix::ffi::OsStringExt;
        assert!(parse(Some(OsString::from_vec(b"/tmp/heed-\xff".to_vec()))).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn rejects_unpaired_utf16_instead_of_replacing_it() {
        use std::os::windows::ffi::OsStringExt;
        assert!(parse(Some(OsString::from_wide(&[67, 58, 92, 0xd800]))).is_err());
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    #[test]
    fn absolute_paths_keep_spaces_unicode_and_webview_under_same_root() {
        let path = if cfg!(windows) {
            PathBuf::from(r"C:\Heed validation\资料")
        } else {
            PathBuf::from("/tmp/Heed validation/资料")
        };
        let selected = parse(Some(path.clone().into_os_string())).unwrap().unwrap();
        assert_eq!(selected, path);
        assert_eq!(webview_directory(&selected).parent(), Some(path.as_path()));
        assert_eq!(webview_directory(&selected).file_name().unwrap(), "webview");
    }

    #[cfg(windows)]
    #[test]
    fn windows_drive_relative_and_root_relative_are_not_absolute() {
        for value in [r"C:profile", r"\profile", r"/profile"] {
            assert!(parse(Some(value.into())).is_err(), "{value}");
        }
    }
}
