//! Exercise API acceptance against the published binary and shared client corpus.
use std::process::Command;

#[test]
fn architecture_api_contracts_hold_through_cli_and_core() {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../scripts/evaluate-api-contracts.py");
    let output = Command::new("python3")
        .arg(script)
        .arg("--core")
        .arg(env!("CARGO_BIN_EXE_heed-core"))
        .output()
        .expect("Python 3 is required for API integration checks");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
