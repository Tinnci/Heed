use std::process::Command;

#[test]
fn real_process_seen_batches_recover_fairly_without_replaying_unknown_store() {
    let result = Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../scripts/test-seen-scheduler.py"
        ))
        .arg("--core")
        .arg(env!("CARGO_BIN_EXE_heed-core"))
        .output()
        .expect("python3 required for loopback process contract");
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        report.as_object().unwrap().len(),
        if cfg!(unix) { 8 } else { 7 }
    );
    assert!(report.as_object().unwrap().values().all(|v| v == true));
}
