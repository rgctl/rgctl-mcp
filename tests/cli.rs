use assert_cmd::Command;
use predicates::prelude::*;

fn cli(temp: &tempfile::TempDir) -> Command {
    let mut command = Command::cargo_bin("rgctl-mcp").expect("binary");
    command
        .env("RGCTL_MCP_CONFIG", temp.path().join("config.toml"))
        .env("RGCTL_MCP_STATE_DIR", temp.path().join("state"))
        .env("RGCTL_MCP_DATA_DIR", temp.path().join("data"));
    command
}

#[test]
fn version_is_available() {
    let temp = tempfile::tempdir().unwrap();
    cli(&temp)
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains("rgctl-mcp 0.1.0"));
}

#[test]
fn empty_registry_is_explained() {
    let temp = tempfile::tempdir().unwrap();
    cli(&temp)
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("no repositories registered"));
}

#[test]
fn add_then_list_json() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("demo");
    std::fs::create_dir_all(&repo).unwrap();

    cli(&temp)
        .args(["add", repo.to_str().unwrap(), "--name", "demo"])
        .assert()
        .success()
        .stdout(predicate::str::contains("registered 'demo'"));

    cli(&temp)
        .args(["list", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"name\": \"demo\""))
        .stdout(predicate::str::contains("\"indexed\": false"));
}

#[test]
fn add_rejects_duplicate_name_for_another_path() {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();

    cli(&temp)
        .args(["add", first.to_str().unwrap(), "--name", "shared"])
        .assert()
        .success();

    cli(&temp)
        .args(["add", second.to_str().unwrap(), "--name", "shared"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("already points at"));
}
