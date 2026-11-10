//! End-to-end `tm` JSON commands. Lives outside the lib so `assert_cmd` can
//! see `CARGO_BIN_EXE_tm` (unset for library unit tests).

use serde_json::Value;

#[test]
fn cli_capabilities_and_config_json() {
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();

    let caps = assert_cmd::Command::cargo_bin("tm")
        .unwrap()
        .args(["capabilities", "--json"])
        .env("TM_CONFIG_DIR", dir.path())
        .env("TM_DATA_DIR", data.path())
        .env_remove("TM_SERVER")
        .env_remove("TM_TOKEN")
        .output()
        .unwrap();
    assert!(
        caps.status.success(),
        "capabilities stderr: {}",
        String::from_utf8_lossy(&caps.stderr)
    );
    let doc: Value = serde_json::from_slice(&caps.stdout).unwrap();
    assert_eq!(doc["name"], "tm");
    assert_eq!(doc["protocol"], 1);
    assert!(doc["server"].is_null());
    assert!(doc["commands"]
        .as_array()
        .unwrap()
        .iter()
        .any(|cmd| cmd["name"] == "send"));

    let cfg = assert_cmd::Command::cargo_bin("tm")
        .unwrap()
        .args(["config", "--json"])
        .env("TM_CONFIG_DIR", dir.path())
        .env("TM_DATA_DIR", data.path())
        .env_remove("TM_SERVER")
        .env_remove("TM_TOKEN")
        .output()
        .unwrap();
    assert!(
        cfg.status.success(),
        "config stderr: {}",
        String::from_utf8_lossy(&cfg.stderr)
    );
    let report: Value = serde_json::from_slice(&cfg.stdout).unwrap();
    assert_eq!(report["configured"], false);
    assert!(report["path"].as_str().unwrap().ends_with("config.toml"));
    assert_eq!(report["token_present"], false);
    assert!(report.get("token").is_none());
    assert_eq!(report["env"]["TM_CONFIG_DIR"], true);
}
