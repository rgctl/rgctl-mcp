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
        .stdout(predicate::str::contains(concat!(
            "rgctl-mcp ",
            env!("CARGO_PKG_VERSION")
        )));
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

#[cfg(unix)]
mod unix_e2e {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn write_mock_rgctl(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
        let script = dir.join("mock-rgctl.sh");
        std::fs::write(&script, body).unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
        script
    }

    #[test]
    fn stdio_mcp_handshake_tools_list_and_calls() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("demo");
        std::fs::create_dir_all(repo.join(".rgctl")).unwrap();
        std::fs::write(repo.join(".rgctl/graph.snapshot.bin"), b"snap").unwrap();

        let mock = write_mock_rgctl(
            temp.path(),
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "rgctl v0.4.30 (https://github.com/rgctl/rgctl)"
  exit 0
fi
echo '{"schema_version":2,"command":"find","returned":1,"total":1,"entities":[{"id":"1","name":"clearCart","type":"function"}]}'
"#,
        );

        cli(&temp)
            .args(["add", repo.to_str().unwrap(), "--name", "demo"])
            .assert()
            .success();

        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"rgctl_query","arguments":{"repo":"demo","op":"find","pattern":"clearCart"}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"rgctl_status","arguments":{"repo":"unknown"}}}"#,
            "\n",
        );

        let output = cli(&temp)
            .args(["--rgctl-binary", mock.to_str().unwrap(), "serve", "--stdio"])
            .write_stdin(input)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();

        let stdout = String::from_utf8(output).unwrap();
        let messages: Vec<serde_json::Value> = stdout
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("valid JSON-RPC line"))
            .collect();

        let init = messages.iter().find(|m| m["id"] == 1).unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "rgctl");
        assert_eq!(
            init["result"]["serverInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );

        let list = messages.iter().find(|m| m["id"] == 2).unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        let insights = tools
            .iter()
            .find(|t| t["name"] == "rgctl_insights")
            .unwrap();
        assert_eq!(insights["annotations"]["readOnlyHint"], true);

        let query = messages.iter().find(|m| m["id"] == 3).unwrap();
        assert_eq!(query["result"]["isError"], false);
        assert_eq!(query["result"]["structuredContent"]["repo"], "demo");
        assert_eq!(
            query["result"]["structuredContent"]["data"]["entities"][0]["name"],
            "clearCart"
        );

        let missing = messages.iter().find(|m| m["id"] == 4).unwrap();
        assert_eq!(missing["result"]["isError"], true);
        assert_eq!(
            missing["result"]["structuredContent"]["error_code"],
            "REPO_NOT_REGISTERED"
        );
    }

    #[test]
    fn doctor_and_where_respect_config_flag_and_init_writes_vscode_stdio_type() {
        let temp = tempfile::tempdir().unwrap();
        let custom_cfg = temp.path().join("custom.toml");
        let repo = temp.path().join("app");
        std::fs::create_dir_all(repo.join(".vscode")).unwrap();

        let mock = write_mock_rgctl(
            temp.path(),
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "rgctl v0.4.30 (https://github.com/rgctl/rgctl)"
  exit 0
fi
echo '{"schema_version":3,"command":"status","status":"missing"}'
exit 1
"#,
        );

        cli(&temp)
            .args([
                "--config",
                custom_cfg.to_str().unwrap(),
                "--rgctl-binary",
                mock.to_str().unwrap(),
                "--repo",
                repo.to_str().unwrap(),
                "init",
                "--name",
                "my-app",
                "--client",
                "vscode",
            ])
            .assert()
            .success();

        let vscode_mcp: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(repo.join(".vscode/mcp.json")).unwrap())
                .unwrap();
        assert_eq!(vscode_mcp["servers"]["rgctl"]["type"], "stdio");

        cli(&temp)
            .args([
                "--config",
                custom_cfg.to_str().unwrap(),
                "--rgctl-binary",
                mock.to_str().unwrap(),
                "where",
            ])
            .assert()
            .success()
            .stdout(predicate::str::contains(custom_cfg.to_str().unwrap()));

        cli(&temp)
            .args([
                "--config",
                custom_cfg.to_str().unwrap(),
                "--rgctl-binary",
                mock.to_str().unwrap(),
                "doctor",
                "--json",
            ])
            .assert()
            .success()
            .stdout(predicate::str::contains(custom_cfg.to_str().unwrap()));
    }

    #[test]
    fn index_wait_exits_nonzero_when_rgctl_fails() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("failing-repo");
        std::fs::create_dir_all(&repo).unwrap();

        let mock = write_mock_rgctl(
            temp.path(),
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "rgctl v0.4.30 (https://github.com/rgctl/rgctl)"
  exit 0
fi
echo "boom" >&2
exit 2
"#,
        );

        cli(&temp)
            .args(["add", repo.to_str().unwrap(), "--name", "failing"])
            .assert()
            .success();

        cli(&temp)
            .args([
                "--rgctl-binary",
                mock.to_str().unwrap(),
                "index",
                "failing",
                "--mode",
                "full",
                "--wait",
            ])
            .assert()
            .failure()
            .stderr(predicate::str::contains("status 'failed'"));
    }
}
