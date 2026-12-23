use std::process::Command;

#[test]
fn agent_reads_and_local_search_through_cli_and_published_core() {
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/test-agent-cli.py");
    let output = Command::new("python3")
        .arg(script)
        .arg("--core")
        .arg(env!("CARGO_BIN_EXE_heed-core"))
        .output()
        .expect("Python 3 is required for CLI integration tests");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
