use std::sync::{Mutex, OnceLock};

use tm_client::config::Config;

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[test]
fn load_save_and_redact() {
    let _guard = env_lock().lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    std::env::set_var("TM_CONFIG_DIR", tmp.path());
    std::env::remove_var("TM_SERVER");
    std::env::remove_var("TM_TOKEN");

    let cfg = Config {
        server_url: "http://127.0.0.1:7878".into(),
        token: Some("tm_0123456789abcd".into()),
        token_cmd: None,
        server_id: Some("srv".into()),
        server_name: None,
        device_name: None,
        theme: None,
        ui_scale: 125,
        font_size: None,
        noise_filter: tm_client::NoiseFilterMode::default(),
        favorite_guids: Vec::new(),
        noise_guids: Vec::new(),
        needs_you: tm_client::NeedsYouConfig::default(),
        ai: None,
    };
    cfg.save().unwrap();
    let loaded = Config::load().unwrap().unwrap();
    assert_eq!(loaded.server_url, cfg.server_url);
    assert_eq!(loaded.token, cfg.token);
    let red = loaded.redacted();
    assert!(red.contains("tm_…abcd"));
    assert!(!red.contains("tm_0123456789abcd"));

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

    std::env::remove_var("TM_CONFIG_DIR");
}

#[test]
fn env_override_without_file() {
    let _guard = env_lock().lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    std::env::set_var("TM_CONFIG_DIR", tmp.path());
    std::env::set_var("TM_SERVER", "http://example:1");
    std::env::set_var("TM_TOKEN", "tm_secret");

    let cfg = Config::load().unwrap().unwrap();
    assert_eq!(cfg.server_url, "http://example:1");
    assert_eq!(cfg.token.as_deref(), Some("tm_secret"));

    std::env::remove_var("TM_CONFIG_DIR");
    std::env::remove_var("TM_SERVER");
    std::env::remove_var("TM_TOKEN");
}

#[test]
fn needs_you_prefs_roundtrip() {
    let _guard = env_lock().lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    std::env::set_var("TM_CONFIG_DIR", tmp.path());
    std::env::remove_var("TM_SERVER");
    std::env::remove_var("TM_TOKEN");

    let mut needs = tm_client::NeedsYouConfig {
        show_cold: true,
        max_age_days: 7,
        ..Default::default()
    };
    needs.upsert_dismissal(tm_client::NeedsYouDismissal {
        guid: "chat-1".into(),
        mode: tm_client::NeedsYouDismissMode::Snooze,
        activity_ms: 42,
    });
    let cfg = Config {
        server_url: "http://127.0.0.1:7878".into(),
        token: Some("tm_token".into()),
        token_cmd: None,
        server_id: None,
        server_name: None,
        device_name: None,
        theme: None,
        ui_scale: 100,
        font_size: None,
        noise_filter: tm_client::NoiseFilterMode::default(),
        favorite_guids: Vec::new(),
        noise_guids: Vec::new(),
        needs_you: needs.clone(),
        ai: None,
    };
    cfg.save().unwrap();
    let loaded = Config::load().unwrap().unwrap();
    assert!(loaded.needs_you.show_waiting);
    assert!(loaded.needs_you.show_cold);
    assert_eq!(loaded.needs_you.max_age_days, 7);
    assert_eq!(loaded.needs_you.dismissals.len(), 1);
    assert_eq!(loaded.needs_you.dismissals[0].guid, "chat-1");
    assert!(loaded.needs_you.is_dismissed("chat-1", 42));
    assert!(!loaded.needs_you.is_dismissed("chat-1", 43));

    std::env::remove_var("TM_CONFIG_DIR");
}

#[test]
fn resolve_token_cmd() {
    let cfg = Config {
        server_url: "http://x".into(),
        token: None,
        token_cmd: Some("printf tm_from_cmd".into()),
        server_id: None,
        server_name: None,
        device_name: None,
        theme: None,
        ui_scale: 125,
        font_size: None,
        noise_filter: tm_client::NoiseFilterMode::default(),
        favorite_guids: Vec::new(),
        noise_guids: Vec::new(),
        needs_you: tm_client::NeedsYouConfig::default(),
        ai: None,
    };
    assert_eq!(cfg.resolve_token().unwrap(), "tm_from_cmd");
}
