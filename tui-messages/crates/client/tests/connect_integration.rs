mod mock_server;

use std::sync::{Mutex, OnceLock};

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use tm_client::config::Config;
use tm_client::connect::{
    diagnose, pair, probe, probe_hosts_for_discovery, user_message, CheckStatus, DiscoveryVia,
};
use tm_client::error::ClientError;
use tm_proto::TmLink;
use tm_proto::{ApiError, ErrorCode, Info, PairRequest, PairResponse, PROTOCOL_VERSION};

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Clone, Default)]
struct PairState {
    code: String,
}

async fn info() -> Json<Info> {
    Json(Info {
        name: "Test Mac".into(),
        server_id: "srv-test".into(),
        version: "0.1.0".into(),
        protocol: PROTOCOL_VERSION,
        pairing_open: true,
        capabilities: vec![],
        epoch: None,
        head: None,
        ready: true,
        ingest: None,
        send: None,
    })
}

async fn info_auth() -> Json<Info> {
    Json(Info {
        name: "Test Mac".into(),
        server_id: "srv-test".into(),
        version: "0.1.0".into(),
        protocol: PROTOCOL_VERSION,
        pairing_open: false,
        capabilities: vec!["sync".into()],
        epoch: Some("epoch-1".into()),
        head: Some(1),
        ready: true,
        ingest: None,
        send: None,
    })
}

async fn pair_handler(
    State(st): State<PairState>,
    Json(body): Json<PairRequest>,
) -> Result<Json<PairResponse>, (StatusCode, Json<ApiError>)> {
    if body.code != st.code {
        return Err((
            StatusCode::FORBIDDEN,
            Json(ApiError::new(ErrorCode::PairingCodeInvalid, "nope")),
        ));
    }
    Ok(Json(PairResponse {
        token: "tm_testtoken1234567890".into(),
        device_id: "dev".into(),
        server_id: "srv-test".into(),
        server_name: "Test Mac".into(),
    }))
}

async fn pair_rate_limit(
    Json(_body): Json<PairRequest>,
) -> Result<Json<PairResponse>, (StatusCode, Json<ApiError>)> {
    Err((
        StatusCode::TOO_MANY_REQUESTS,
        Json(ApiError::new(ErrorCode::RateLimited, "slow down").with_retry_after_ms(12_000)),
    ))
}

async fn start_pair_server(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    format!("http://127.0.0.1:{}", addr.port())
}

#[tokio::test]
async fn probe_and_pair_success() {
    let tmp = tempfile::tempdir().unwrap();
    {
        let _guard = env_lock().lock().unwrap();
        std::env::set_var("TM_CONFIG_DIR", tmp.path());
    }

    let router = Router::new()
        .route("/v1/info", get(info))
        .route("/v1/pair", post(pair_handler))
        .with_state(PairState {
            code: "K7QX-92MF".into(),
        });
    let base = start_pair_server(router).await;
    let host = base.strip_prefix("http://").unwrap();
    let link = TmLink::parse(host).unwrap();

    let probed = probe(&link).await.unwrap();
    assert_eq!(probed.info.name, "Test Mac");

    let cfg = pair(&link, "K7QX-92MF", "test-device").await.unwrap();
    assert_eq!(cfg.server_name.as_deref(), Some("Test Mac"));
    assert!(cfg.token.as_ref().is_some_and(|t| t.starts_with("tm_")));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(Config::path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    {
        let _guard = env_lock().lock().unwrap();
        std::env::remove_var("TM_CONFIG_DIR");
    }
}

#[tokio::test]
async fn unreachable_host_message() {
    let link = TmLink::new("127.0.0.1", 1);
    let err = probe(&link).await.unwrap_err();
    let msg = user_message(&err);
    assert!(msg.contains("connection") || msg.contains("reach") || msg.contains("timed out"));
}

#[tokio::test]
async fn wrong_code_message() {
    let router = Router::new()
        .route("/v1/info", get(info))
        .route("/v1/pair", post(pair_handler))
        .with_state(PairState {
            code: "K7QX-92MF".into(),
        });
    let base = start_pair_server(router).await;
    let link = TmLink::parse(base.strip_prefix("http://").unwrap()).unwrap();
    let err = pair(&link, "ABCD-EFGH", "dev").await.unwrap_err();
    assert!(user_message(&err).contains("tmd pair"));
}

#[tokio::test]
async fn rate_limited_message() {
    let router = Router::new()
        .route("/v1/info", get(info))
        .route("/v1/pair", post(pair_rate_limit));
    let base = start_pair_server(router).await;
    let link = TmLink::parse(base.strip_prefix("http://").unwrap()).unwrap();
    let err = pair(&link, "K7QX-92MF", "dev").await.unwrap_err();
    assert!(user_message(&err).contains("12s"));
}

#[tokio::test]
async fn protocol_mismatch() {
    async fn bad_proto() -> Json<Info> {
        Json(Info {
            name: "x".into(),
            server_id: "s".into(),
            version: "0".into(),
            protocol: 99,
            pairing_open: true,
            capabilities: vec![],
            epoch: None,
            head: None,
            ready: true,
            ingest: None,
            send: None,
        })
    }
    let router = Router::new().route("/v1/info", get(bad_proto));
    let base = start_pair_server(router).await;
    let link = TmLink::parse(base.strip_prefix("http://").unwrap()).unwrap();
    let err = probe(&link).await.unwrap_err();
    assert!(matches!(err, ClientError::ProtocolMismatch { .. }));
    assert!(user_message(&err).contains("newer"));
}

#[tokio::test]
async fn discovery_probe_two_servers() {
    let ok = Router::new().route("/v1/info", get(info));
    let bad = Router::new().route("/v1/info", get(bad_proto_empty));

    async fn bad_proto_empty() -> Json<Info> {
        Json(Info {
            name: "bad".into(),
            server_id: "bad".into(),
            version: "0".into(),
            protocol: 9,
            pairing_open: false,
            capabilities: vec![],
            epoch: None,
            head: None,
            ready: true,
            ingest: None,
            send: None,
        })
    }

    let ok_base = start_pair_server(ok).await;
    let bad_base = start_pair_server(bad).await;
    let ok_host = ok_base.strip_prefix("http://").unwrap();
    let bad_host = bad_base.strip_prefix("http://").unwrap();

    let found = probe_hosts_for_discovery(&[ok_host, bad_host], DiscoveryVia::Tailscale).await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].server_id, "srv-test");
}

#[tokio::test]
async fn diagnose_ordering_with_config() {
    let router = Router::new().route("/v1/info", get(info_auth));
    let base = start_pair_server(router).await;

    let cfg = Config {
        server_url: base.clone(),
        token: Some("tm_testtoken1234567890".into()),
        token_cmd: None,
        server_id: Some("srv-test".into()),
        server_name: Some("Test Mac".into()),
        device_name: Some("dev".into()),
        theme: None,
        ui_scale: 125,
        font_size: None,
        noise_filter: tm_client::NoiseFilterMode::default(),
        favorite_guids: Vec::new(),
        noise_guids: Vec::new(),
        needs_you: tm_client::NeedsYouConfig::default(),
        ai: None,
    };

    let checks = diagnose(Some(&cfg)).await;
    assert!(checks
        .iter()
        .any(|c| c.name == "Configuration" && c.status == CheckStatus::Pass));
    let auth = checks.iter().find(|c| c.name == "Authentication");
    assert!(auth.is_some());
    let names: Vec<_> = checks.iter().map(|c| c.name.as_str()).collect();
    let cfg_pos = names.iter().position(|&n| n == "Configuration").unwrap();
    let url_pos = names.iter().position(|&n| n == "Server URL").unwrap();
    assert!(cfg_pos < url_pos);
    let auth_fail = checks.iter().find(|c| c.name == "Authentication");
    if let Some(a) = auth_fail {
        if a.status == CheckStatus::Fail {
            assert!(a.fix.as_ref().is_some_and(|f| f.contains("tm connect")));
        }
    }
    assert!(
        checks
            .iter()
            .all(|c| c.name != "Ingest" || c.status != CheckStatus::Fail),
        "old servers without ingest must not fail doctor"
    );
}

fn diagnose_cfg(base: String) -> Config {
    Config {
        server_url: base,
        token: Some("tm_testtoken1234567890".into()),
        token_cmd: None,
        server_id: Some("srv-test".into()),
        server_name: Some("Test Mac".into()),
        device_name: Some("dev".into()),
        theme: None,
        ui_scale: 125,
        font_size: None,
        noise_filter: tm_client::NoiseFilterMode::default(),
        favorite_guids: Vec::new(),
        noise_guids: Vec::new(),
        needs_you: tm_client::NeedsYouConfig::default(),
        ai: None,
    }
}

#[tokio::test]
async fn diagnose_warns_when_ingest_is_stale() {
    async fn stale() -> Json<Info> {
        Json(Info {
            name: "Test Mac".into(),
            server_id: "srv-test".into(),
            version: "0.1.0".into(),
            protocol: PROTOCOL_VERSION,
            pairing_open: false,
            capabilities: vec!["sync".into()],
            epoch: Some("epoch-1".into()),
            head: Some(1),
            ready: true,
            ingest: Some(tm_proto::InfoIngest {
                ok: false,
                live: false,
                last_sync_ms: Some(1),
                schema_profile: Some("macos26".into()),
            }),
            send: Some(tm_proto::InfoSend {
                automation_ok: true,
            }),
        })
    }
    let router = Router::new().route("/v1/info", get(stale));
    let base = start_pair_server(router).await;
    let checks = diagnose(Some(&diagnose_cfg(base))).await;
    let ingest = checks
        .iter()
        .find(|c| c.name == "Ingest")
        .expect("ingest check");
    assert_eq!(ingest.status, CheckStatus::Warn);
    assert!(ingest.detail.contains("stale"));
    assert!(!checks
        .iter()
        .any(|c| c.status == CheckStatus::Fail && c.name == "Ingest"));
}

#[tokio::test]
async fn diagnose_old_server_without_ingest_still_auths() {
    let router = Router::new().route("/v1/info", get(info_auth));
    let base = start_pair_server(router).await;
    let checks = diagnose(Some(&diagnose_cfg(base))).await;
    let auth = checks
        .iter()
        .find(|c| c.name == "Authentication")
        .expect("auth check");
    assert_eq!(auth.status, CheckStatus::Pass);
    assert!(checks.iter().all(|c| c.name != "Ingest"));
}
