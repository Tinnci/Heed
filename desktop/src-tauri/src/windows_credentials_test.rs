//! Opt-in tests of the real Windows backend, limited to one unique synthetic key.
use super::{AccountLocation, AccountSetup, IMAP_CREDENTIAL_SERVICE, ProfileInfo};
use std::path::PathBuf;

fn scope() -> (PathBuf, String) {
    assert_eq!(
        std::env::var("HEED_WINDOWS_CREDENTIAL_TEST").as_deref(),
        Ok("1"),
        "use scripts/test-windows-credentials.py"
    );
    let account = std::env::var("HEED_CREDENTIAL_TEST_ACCOUNT").unwrap();
    let token = account.strip_prefix("heed-windows-test-").unwrap();
    assert!(token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()));
    let root = PathBuf::from(std::env::var_os("HEED_CREDENTIAL_TEST_DIR").unwrap());
    assert!(root.is_absolute() && root.is_dir());
    assert_eq!(
        root.file_name().unwrap().to_str().unwrap(),
        format!("heed-windows-credentials-{token}")
    );
    (root, account)
}

fn entry(account: &str) -> keyring::Entry {
    keyring::Entry::new(IMAP_CREDENTIAL_SERVICE, account).unwrap()
}

fn absent(entry: &keyring::Entry) -> bool {
    matches!(entry.get_password(), Err(keyring::Error::NoEntry))
}

struct OwnedCredential {
    entry: keyring::Entry,
}

impl Drop for OwnedCredential {
    fn drop(&mut self) {
        // The separately invoked cleanup test verifies this, including after panic.
        match self.entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(_) => eprintln!("synthetic credential cleanup needs retry"),
        }
    }
}

#[test]
#[ignore = "writes one synthetic Windows credential; use scripts/test-windows-credentials.py"]
fn roundtrip() {
    use std::io::Write;
    let (root, account) = scope();
    let credential = entry(&account);
    assert!(
        absent(&credential),
        "refuse to overwrite any existing target"
    );
    // The runner invokes cleanup even after timeout. This ownership marker is
    // created only after absence is established, before the first possible write.
    let mut marker = std::fs::File::create_new(root.join("owned-target")).unwrap();
    marker.write_all(account.as_bytes()).unwrap();
    marker.sync_all().unwrap();
    drop(marker);
    let owned = OwnedCredential { entry: credential };
    let profile_dir = root.join("profile");
    std::fs::create_dir(&profile_dir).unwrap();
    let make_setup = || AccountSetup {
        account_id: account.clone(),
        host: "127.0.0.1".into(),
        port: 3143,
        username: "synthetic-user".into(),
        mailbox: "INBOX".into(),
        transport: "local_plaintext".into(),
        password: "synthetic-first-密碼".into(),
    };
    super::save_account(profile_dir.clone(), make_setup()).unwrap();
    assert!(owned.entry.get_password().unwrap() == "synthetic-first-密碼");
    println!("credential created with Unicode password");
    assert!(
        std::env::var("HEED_WINDOWS_CREDENTIAL_INJECT_PANIC").as_deref() != Ok("1"),
        "intentional failure after synthetic credential creation"
    );
    let config_before = std::fs::read(profile_dir.join("imap.json")).unwrap();
    let config: serde_json::Value = serde_json::from_slice(&config_before).unwrap();
    let mut keys: Vec<_> = config
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "account_id",
            "host",
            "mailbox",
            "port",
            "transport",
            "username"
        ]
    );
    assert!(!String::from_utf8_lossy(&config_before).contains("synthetic-first"));
    assert!(super::save_account(profile_dir.clone(), make_setup()).is_err());
    assert!(owned.entry.get_password().unwrap() == "synthetic-first-密碼");
    println!("config excludes password; duplicate setup rejected without replacement");
    let read_in_child = |expected: &str| {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "windows_credentials_test::child_read",
            ])
            .env("HEED_CREDENTIAL_EXPECTED", expected)
            .status()
            .unwrap();
        assert!(status.success(), "fresh-process credential read failed");
    };
    read_in_child("synthetic-first-密碼");
    owned.entry.delete_credential().unwrap();
    assert!(absent(&owned.entry));
    let profile = ProfileInfo {
        account_id: Some(account),
        mailbox: Some("INBOX".into()),
        online: false,
        setup_blocked: false,
    };
    super::replace_password(&profile, "synthetic-recovered-🔑", super::store_password).unwrap();
    read_in_child("synthetic-recovered-🔑");
    super::replace_password(&profile, "synthetic-replaced-secret", super::store_password).unwrap();
    read_in_child("synthetic-replaced-secret");
    assert_eq!(
        std::fs::read(profile_dir.join("imap.json")).unwrap(),
        config_before
    );
    println!(
        "missing/recovered/replaced credentials verified across fresh processes; config unchanged"
    );
    drop(owned);
    assert!(absent(&entry(profile.account_id.as_deref().unwrap())));
    println!("synthetic target removed and NoEntry verified");
}

#[test]
#[ignore = "child of the opt-in Windows credential roundtrip"]
fn child_read() {
    let (root, expected_account) = scope();
    let account: AccountLocation =
        serde_json::from_slice(&std::fs::read(root.join("profile/imap.json")).unwrap()).unwrap();
    assert_eq!(account.account_id, expected_account);
    let actual = entry(&expected_account).get_password().unwrap();
    assert!(actual == std::env::var("HEED_CREDENTIAL_EXPECTED").unwrap());
}

#[test]
#[ignore = "claims one absent synthetic target before the opt-in packaged GUI test"]
fn gui_prepare() {
    use std::io::Write;
    let (root, account) = scope();
    assert!(
        absent(&entry(&account)),
        "refuse any existing credential target"
    );
    let mut marker = std::fs::File::create_new(root.join("owned-target")).unwrap();
    marker.write_all(account.as_bytes()).unwrap();
    marker.sync_all().unwrap();
    // No credential is written here. Only the real setup form may create it.
    println!("absent synthetic GUI credential target claimed");
}

#[test]
#[ignore = "verifies the one credential created by the opt-in packaged GUI test"]
fn gui_read() {
    let (root, expected_account) = scope();
    assert_eq!(
        std::fs::read_to_string(root.join("owned-target")).unwrap(),
        expected_account
    );
    let account: AccountLocation =
        serde_json::from_slice(&std::fs::read(root.join("Heed profile 资料/imap.json")).unwrap())
            .unwrap();
    assert_eq!(account.account_id, expected_account);
    assert!(
        entry(&expected_account).get_password().unwrap()
            == std::env::var("HEED_CREDENTIAL_EXPECTED").unwrap()
    );
    println!("GUI-created synthetic credential verified by a separate process");
}

#[test]
#[ignore = "cleanup for the opt-in Windows credential test only"]
fn cleanup() {
    let (root, account) = scope();
    let marker = root.join("owned-target");
    if !marker.exists() {
        println!("no ownership marker; no credential touched");
        return;
    }
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), account);
    let credential = entry(&account);
    let already_absent = absent(&credential);
    println!("cleanup target initially absent: {already_absent}");
    if !already_absent {
        credential.delete_credential().unwrap();
    }
    assert!(absent(&credential), "synthetic credential cleanup failed");
    std::fs::remove_file(marker).unwrap();
    println!("cleanup independently verified NoEntry for the owned synthetic target");
}
