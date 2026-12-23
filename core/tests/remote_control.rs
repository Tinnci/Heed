use std::process::Command;
#[test]
fn actual_process_deadlines_and_cancellation_preserve_remote_and_local_boundaries() {
    let output = Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../scripts/test-remote-control.py"
        ))
        .arg("--core")
        .arg(env!("CARGO_BIN_EXE_heed-core"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report.as_object().unwrap().len(),
        if cfg!(unix) { 9 } else { 7 }
    );
    assert!(
        report
            .as_object()
            .unwrap()
            .values()
            .all(|value| value == true)
    );
}
