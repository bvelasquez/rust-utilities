//! Fresh-machine acceptance walkthrough against real `tmd` and `tm` binaries.

use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use assert_cmd::cargo::cargo_bin;
use assert_cmd::Command as AssertCommand;
use serde_json::Value;
use tempfile::TempDir;
use tm_proto::TmLink;
use tm_server::testutil::chatdb_fixture::{seed_basic, FixtureDb, MsgSpec};

const CMD_TIMEOUT: Duration = Duration::from_secs(45);
const INFO_POLL: Duration = Duration::from_secs(10);
const POLL_STEP: Duration = Duration::from_millis(200);

struct ServerChild {
    child: Child,
    stderr: Arc<Mutex<String>>,
}

impl ServerChild {
    fn spawn(port: u16, data_dir: &str, env: &[(&str, &str)]) -> std::io::Result<Self> {
        let tmd = cargo_bin("tmd");
        let mut cmd = Command::new(&tmd);
        cmd.args([
            "serve",
            "--bind",
            &format!("127.0.0.1:{port}"),
            "--data-dir",
            data_dir,
        ]);
        for (key, val) in env {
            cmd.env(key, val);
        }
        cmd.stdout(Stdio::null());
        let stderr = Arc::new(Mutex::new(String::new()));
        let err_buf = Arc::clone(&stderr);
        cmd.stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        if let Some(mut err) = child.stderr.take() {
            let err_buf = Arc::clone(&err_buf);
            std::thread::spawn(move || {
                let _ = err.read_to_string(&mut err_buf.lock().unwrap_or_else(|p| p.into_inner()));
            });
        }
        Ok(Self { child, stderr })
    }

    fn wait_info(port: u16) -> bool {
        block_on(wait_info_http(port))
    }
}

impl Drop for ServerChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Env {
    _home: TempDir,
    _tmd_data: TempDir,
    _tm_config: TempDir,
    _tm_data: TempDir,
    _chat_parent: TempDir,
    fixture: FixtureDb,
    seed: tm_server::testutil::chatdb_fixture::Seed,
    tmd_env: Vec<(String, String)>,
    tm_env: Vec<(String, String)>,
    port: u16,
}

impl Env {
    fn new() -> Self {
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
            listener.local_addr().expect("addr").port()
        };
        let home = TempDir::new().expect("home tempdir");
        let tmd_data = TempDir::new().expect("tmd data");
        let tm_config = TempDir::new().expect("tm config");
        let tm_data = TempDir::new().expect("tm data");
        let chat_parent = TempDir::new().expect("chat parent");
        let chat_path = chat_parent.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).expect("fixture db");
        let seed = seed_basic(&fixture);

        let tmd_env = vec![
            ("HOME".into(), path_str(home.path())),
            ("TMD_DATA_DIR".into(), path_str(tmd_data.path())),
            ("TMD_CHAT_DB".into(), path_str(&chat_path)),
            ("TMD_SENDER".into(), "dry-run".into()),
            ("TMD_SERVER_NAME".into(), "e2e-mac".into()),
        ];
        let tm_env = vec![
            ("HOME".into(), path_str(home.path())),
            ("TM_CONFIG_DIR".into(), path_str(tm_config.path())),
            ("TM_DATA_DIR".into(), path_str(tm_data.path())),
        ];
        Self {
            _home: home,
            _tmd_data: tmd_data,
            _tm_config: tm_config,
            _tm_data: tm_data,
            _chat_parent: chat_parent,
            fixture,
            seed,
            tmd_env,
            tm_env,
            port,
        }
    }

    fn tmd_env_refs(&self) -> Vec<(&str, &str)> {
        self.tmd_env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect()
    }

    fn tm_env_refs(&self) -> Vec<(&str, &str)> {
        self.tm_env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect()
    }

    fn tm_env(&self) -> Vec<(String, String)> {
        self.tm_env.clone()
    }

    fn server_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn connect_link(&self, code: &str) -> String {
        format!("tm://127.0.0.1:{}?code={code}", self.port)
    }
}

fn path_str(path: &Path) -> String {
    path.display().to_string()
}

fn sibling_tm_binary() -> Option<PathBuf> {
    let tmd = cargo_bin("tmd");
    let tm = tmd.with_file_name("tm");
    if tm.is_file() {
        Some(tm)
    } else {
        None
    }
}

fn run_tmd(args: &[&str], env: &[(&str, &str)]) -> assert_cmd::assert::Assert {
    let mut cmd = AssertCommand::new(cargo_bin("tmd"));
    cmd.args(args).envs(env.iter().copied());
    cmd.timeout(CMD_TIMEOUT).assert()
}

fn run_tm(tm: &Path, args: &[&str], env: &[(&str, &str)]) -> assert_cmd::assert::Assert {
    let mut cmd = AssertCommand::new(tm);
    cmd.args(args).envs(env.iter().copied());
    cmd.timeout(CMD_TIMEOUT).assert()
}

fn run_tm_failure(tm: &Path, args: &[&str], env: &[(&str, &str)]) -> assert_cmd::assert::Assert {
    let mut cmd = AssertCommand::new(tm);
    cmd.args(args).envs(env.iter().copied());
    cmd.timeout(CMD_TIMEOUT).assert()
}

fn capture(assert: &assert_cmd::assert::Assert) -> (String, String) {
    let output = assert.get_output();
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn parse_json_stdout(stdout: &str) -> Value {
    serde_json::from_str(stdout.trim()).expect("valid json on stdout")
}

fn assert_no_token_leak(outputs: &[String], token: &str) {
    assert!(
        !token.is_empty(),
        "token must be non-empty to run leak check"
    );
    for blob in outputs {
        assert!(
            !blob.contains(token),
            "token leaked in captured output:\n{blob}"
        );
    }
}

fn insert_outgoing(fixture: &FixtureDb, chat_rowid: i64, text: &str) {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;
    fixture.add_message(
        &MsgSpec::default()
            .chat_rowid(chat_rowid)
            .text(text)
            .is_from_me(true)
            .date_ms(now_ms)
            .is_sent(true)
            .is_delivered(true),
    );
}

fn read_token_from_config(config_dir: &Path) -> String {
    let path = config_dir.join("config.toml");
    let raw = std::fs::read_to_string(&path).expect("config.toml exists");
    for line in raw.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("token = ") {
            return rest.trim_matches('"').to_string();
        }
    }
    panic!("token missing from {}", path.display());
}

fn poll_outbox_confirmed(base: &str, token: &str, client_id: &str, timeout: Duration) -> bool {
    block_on(poll_outbox_http(base, token, client_id, timeout))
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(future)
}

async fn wait_info_http(port: u16) -> bool {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .expect("http client");
    let url = format!("http://127.0.0.1:{port}/v1/info");
    let deadline = Instant::now() + INFO_POLL;
    while Instant::now() < deadline {
        if let Ok(resp) = client.get(&url).send().await {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    if v.get("protocol").and_then(Value::as_i64) == Some(1) {
                        return true;
                    }
                }
            }
        }
        tokio::time::sleep(POLL_STEP).await;
    }
    false
}

async fn poll_outbox_http(base: &str, token: &str, client_id: &str, timeout: Duration) -> bool {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .expect("http client");
    let url = format!("{base}/v1/outbox/{client_id}");
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(resp) = client
            .get(&url)
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    if v.get("state").and_then(Value::as_str) == Some("confirmed") {
                        return true;
                    }
                }
            }
        }
        tokio::time::sleep(POLL_STEP).await;
    }
    false
}

#[test]
fn fresh_machine_walkthrough() {
    let started = Instant::now();
    let Some(tm) = sibling_tm_binary() else {
        eprintln!("SKIP: `tm` binary not found; run `cargo build -p tm-tui` first.");
        return;
    };

    let env = Env::new();
    let mut captured: Vec<String> = Vec::new();

    let tmd_data = env
        .tmd_env
        .iter()
        .find(|(k, _)| k == "TMD_DATA_DIR")
        .map(|(_, v)| v.as_str())
        .expect("TMD_DATA_DIR");
    let server =
        ServerChild::spawn(env.port, tmd_data, &env.tmd_env_refs()).expect("spawn tmd serve");
    assert!(
        ServerChild::wait_info(env.port),
        "GET /v1/info did not become ready within {:?}; tmd stderr:\n{}",
        INFO_POLL,
        server.stderr.lock().unwrap_or_else(|p| p.into_inner())
    );

    let pair_assert = run_tmd(&["pair", "--json"], &env.tmd_env_refs()).success();
    let (pair_out, pair_err) = capture(&pair_assert);
    captured.push(pair_out.clone());
    captured.push(pair_err);
    let pair_json = parse_json_stdout(&pair_out);
    let code = pair_json["code"].as_str().expect("pair code");
    let pair_link = pair_json["link"].as_str().unwrap_or("");
    if !pair_link.contains(&env.port.to_string()) {
        eprintln!(
            "NOTE (UX): `tmd pair --json` link {pair_link:?} does not include serve port {}",
            env.port
        );
    }

    let wrong_link = env.connect_link("ZZZZ-ZZZZ");
    let wrong = run_tm_failure(&tm, &["connect", &wrong_link, "--json"], &env.tm_env_refs())
        .failure()
        .code(1);
    let (w_out, w_err) = capture(&wrong);
    let combined_wrong = format!("{w_out}{w_err}");
    captured.push(w_out);
    captured.push(w_err);
    assert!(
        combined_wrong.contains("tmd pair") || combined_wrong.contains("wrong"),
        "wrong-code connect should mention pairing failure; got:\n{combined_wrong}"
    );

    let good_link = env.connect_link(code);
    let connect = run_tm(&tm, &["connect", &good_link, "--json"], &env.tm_env_refs()).success();
    let (c_out, c_err) = capture(&connect);
    captured.push(c_out.clone());
    captured.push(c_err);
    let connect_json = parse_json_stdout(&c_out);
    assert_eq!(connect_json["connected"], true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let config_path = env._tm_config.path().join("config.toml");
        let mode = std::fs::metadata(&config_path)
            .expect("config file")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "config file must be mode 0600");
    }

    let reuse = run_tm_failure(&tm, &["connect", &good_link, "--json"], &env.tm_env_refs())
        .failure()
        .code(1);
    let (r_out, r_err) = capture(&reuse);
    let reuse_msg = format!("{r_out}{r_err}");
    captured.push(r_out);
    captured.push(r_err);
    assert!(
        reuse_msg.contains("tmd pair"),
        "reused pairing code should fail with plain-language hint"
    );

    let token = read_token_from_config(env._tm_config.path());

    let chats = run_tm(&tm, &["chats", "--json"], &env.tm_env_refs()).success();
    let (chats_out, chats_err) = capture(&chats);
    captured.push(chats_out.clone());
    captured.push(chats_err);
    let chats_json = parse_json_stdout(&chats_out);
    let items = chats_json["chats"].as_array().expect("chats array");
    assert_eq!(items.len(), 3, "expected three seeded chats");
    let guids: Vec<&str> = items
        .iter()
        .filter_map(|c| c.get("guid").and_then(Value::as_str))
        .collect();
    assert!(guids.contains(&env.seed.dm_chat_guid.as_str()));
    assert!(guids.contains(&env.seed.group_chat_guid.as_str()));
    assert!(guids.contains(&env.seed.email_chat_guid.as_str()));
    let kinds: Vec<&str> = items
        .iter()
        .filter_map(|c| c.get("kind").and_then(Value::as_str))
        .collect();
    assert_eq!(
        kinds.iter().filter(|k| **k == "direct").count(),
        2,
        "two direct chats"
    );
    assert_eq!(
        kinds.iter().filter(|k| **k == "group").count(),
        1,
        "one group chat"
    );

    let history = run_tm(
        &tm,
        &["history", &env.seed.dm_chat_guid, "--json", "--limit", "5"],
        &env.tm_env_refs(),
    )
    .success();
    let (hist_out, hist_err) = capture(&history);
    captured.push(hist_out.clone());
    captured.push(hist_err);
    let hist_json = parse_json_stdout(&hist_out);
    let messages = hist_json["messages"].as_array().expect("messages array");
    assert!(!messages.is_empty());
    assert!(messages.len() <= 5);
    let mut last_ms = i64::MIN;
    for msg in messages {
        let ms = msg.get("sent_ms").and_then(Value::as_i64).unwrap_or(0);
        assert!(ms >= last_ms, "history must be chronological");
        last_ms = ms;
        let guid = msg.get("guid").and_then(Value::as_str).unwrap_or("");
        assert_ne!(guid, env.seed.tapback_guid, "tapback rows must be omitted");
    }

    let send_nowait = run_tm(
        &tm,
        &[
            "send",
            "--chat",
            &env.seed.dm_chat_guid,
            "e2e hello",
            "--json",
            "--no-wait",
        ],
        &env.tm_env_refs(),
    )
    .success();
    let (send_out, send_err) = capture(&send_nowait);
    captured.push(send_out.clone());
    captured.push(send_err);
    let send_json = parse_json_stdout(&send_out);
    let client_id = send_json["client_id"]
        .as_str()
        .expect("client_id from send");
    assert!(
        send_json.get("state").and_then(Value::as_str) == Some("queued")
            || send_json.get("state").and_then(Value::as_str) == Some("sending")
            || send_json.get("state").and_then(Value::as_str) == Some("sent"),
        "send should progress without waiting: {:?}",
        send_json.get("state")
    );

    insert_outgoing(&env.fixture, env.seed.dm_chat_rowid, "e2e hello");
    assert!(
        poll_outbox_confirmed(
            &env.server_url(),
            &token,
            client_id,
            Duration::from_secs(15)
        ),
        "outbox should reach confirmed after inserting matching chat.db row"
    );

    let tm_path = tm.clone();
    let tm_env_send = env.tm_env();
    let dm_guid = env.seed.dm_chat_guid.clone();
    let send_join = std::thread::spawn(move || {
        let env_refs: Vec<(&str, &str)> = tm_env_send
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        run_tm(
            &tm_path,
            &["send", "--chat", &dm_guid, "e2e confirm wait", "--json"],
            &env_refs,
        )
        .success()
    });
    std::thread::sleep(Duration::from_secs(1));
    insert_outgoing(&env.fixture, env.seed.dm_chat_rowid, "e2e confirm wait");
    let send_wait = send_join.join().expect("send thread join");
    let (sw_out, sw_err) = capture(&send_wait);
    captured.push(sw_out.clone());
    captured.push(sw_err);
    let sw_json = parse_json_stdout(&sw_out);
    assert_eq!(
        sw_json.get("state").and_then(Value::as_str),
        Some("confirmed"),
        "default wait path should confirm once matching row appears"
    );

    let caps = run_tm(&tm, &["capabilities", "--json"], &env.tm_env_refs()).success();
    let (cap_out, cap_err) = capture(&caps);
    captured.push(cap_out.clone());
    captured.push(cap_err);

    let cfg_cmd = run_tm(&tm, &["config", "--json"], &env.tm_env_refs()).success();
    let (cfg_out, cfg_err) = capture(&cfg_cmd);
    captured.push(cfg_out.clone());
    captured.push(cfg_err);
    let cfg_json = parse_json_stdout(&cfg_out);
    assert_eq!(cfg_json["configured"], true);
    assert_eq!(cfg_json["token_present"], true);

    let devices_out = run_tmd(&["devices", "--json"], &env.tmd_env_refs())
        .success()
        .get_output()
        .stdout
        .clone();
    let devices: Value = serde_json::from_slice(&devices_out).expect("devices json");
    let devices_arr = devices.as_array().expect("devices array");
    assert!(
        !devices_arr.is_empty(),
        "at least one paired device after connect"
    );
    let device_id = devices_arr[0]["id"].as_str().expect("device id");
    let prefix = device_id.chars().take(8).collect::<String>();

    let status = run_tmd(&["status", "--json"], &env.tmd_env_refs()).success();
    let (status_out, status_err) = capture(&status);
    captured.push(status_out.clone());
    captured.push(status_err);
    let _: Value = parse_json_stdout(&status_out);

    let doctor_cmd = AssertCommand::new(cargo_bin("tmd"))
        .args(["doctor", "--json"])
        .envs(env.tmd_env_refs())
        .timeout(CMD_TIMEOUT)
        .output()
        .expect("tmd doctor");
    let doctor_out = String::from_utf8_lossy(&doctor_cmd.stdout).into_owned();
    let doctor_err = String::from_utf8_lossy(&doctor_cmd.stderr).into_owned();
    captured.push(doctor_out.clone());
    captured.push(doctor_err);
    let _: Value = serde_json::from_str(doctor_out.trim()).expect("doctor emits valid json");

    assert_no_token_leak(&captured, &token);

    let revoke = run_tmd(&["devices", "revoke", &prefix], &env.tmd_env_refs()).success();
    let (rev_out, rev_err) = capture(&revoke);
    captured.push(rev_out);
    captured.push(rev_err);

    let unauthorized = run_tm_failure(&tm, &["chats", "--json"], &env.tm_env_refs())
        .failure()
        .code(2);
    let (u_out, u_err) = capture(&unauthorized);
    let unauth = format!("{u_out}{u_err}");
    captured.push(u_out);
    captured.push(u_err);
    assert!(
        unauth.contains("unauthorized") || unauth.contains("connect"),
        "revoked token should hint reconnect; got:\n{unauth}"
    );

    let elapsed = started.elapsed();
    eprintln!(
        "e2e_binaries walkthrough finished in {:.2}s",
        elapsed.as_secs_f64()
    );

    assert!(TmLink::parse(&good_link).is_ok());
}
