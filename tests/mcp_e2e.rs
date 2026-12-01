//! Integration-test entry points for the release MCP binary.
//!
//! The heavy suite lives in `scripts/integration/run-e2e.sh` because it needs
//! real corpora (coolstore, metasfresh), a release build, and optionally a
//! coding-agent host. The ignored test makes it discoverable from `cargo test`.

use std::path::PathBuf;
use std::process::Command;

fn script(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join("integration")
        .join(name)
}

#[test]
fn integration_scripts_exist() {
    for name in ["mcp_matrix.py", "agent-smoke.sh", "run-e2e.sh"] {
        let path = script(name);
        assert!(
            path.is_file(),
            "missing integration script {}",
            path.display()
        );
    }
}

#[test]
#[ignore = "requires release build, python3, real corpora, and Claude Code"]
fn mcp_end_to_end() {
    let status = Command::new("bash")
        .arg(script("run-e2e.sh"))
        .arg("--skip-build")
        .status()
        .expect("run scripts/integration/run-e2e.sh");
    assert!(status.success(), "MCP end-to-end suite failed");
}
