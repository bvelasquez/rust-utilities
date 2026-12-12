//! `tm tone` — show / set voice profile overrides and mining controls.

use serde_json::json;
use tm_client::{data_dir, Cache, Config};
use tm_shell::ai::{
    backfill_from_outgoing, clear_overrides, dimension_str, effective_dimensions, load_tone,
    override_str, set_mining_paused, set_override, ToneDimensions, ToneOverrides, ToneProfile,
    TONE_KEYS,
};

use crate::args::ToneCmd;

use super::common::{fail, print_json, print_text, CliError};

pub async fn run(cmd: Option<&ToneCmd>, json: bool) -> anyhow::Result<()> {
    match exec(cmd) {
        Ok(value) => {
            if json {
                if let Err(err) = print_json(&value) {
                    fail(err.exit, &err.message, true);
                }
            } else if let Err(err) = print_text(&format_text(cmd, &value)) {
                fail(err.exit, &err.message, false);
            }
            Ok(())
        }
        Err(err) => fail(err.exit, &err.message, json),
    }
}

fn exec(cmd: Option<&ToneCmd>) -> Result<serde_json::Value, CliError> {
    match cmd {
        None | Some(ToneCmd::Show) => {
            let profile = load_tone();
            Ok(profile_json(&profile))
        }
        Some(ToneCmd::Set { key, value }) => {
            let profile = set_override(key, value).map_err(CliError::error)?;
            Ok(json!({
                "ok": true,
                "profile": profile_json(&profile),
            }))
        }
        Some(ToneCmd::Clear) => {
            let profile =
                clear_overrides().map_err(|e| CliError::error(format!("clear failed: {e}")))?;
            Ok(json!({ "ok": true, "profile": profile_json(&profile) }))
        }
        Some(ToneCmd::Pause) => {
            let profile = set_mining_paused(true)
                .map_err(|e| CliError::error(format!("pause failed: {e}")))?;
            Ok(json!({ "ok": true, "mining_paused": true, "profile": profile_json(&profile) }))
        }
        Some(ToneCmd::Resume) => {
            let profile = set_mining_paused(false)
                .map_err(|e| CliError::error(format!("resume failed: {e}")))?;
            Ok(json!({ "ok": true, "mining_paused": false, "profile": profile_json(&profile) }))
        }
        Some(ToneCmd::Backfill { limit }) => {
            let limit = (*limit as usize).clamp(1, 40);
            let result = run_backfill(limit)?;
            Ok(json!({
                "ok": true,
                "added": result.added,
                "considered": result.considered,
                "profile": profile_json(&result.profile),
            }))
        }
    }
}

fn run_backfill(limit: usize) -> Result<tm_shell::ai::BackfillResult, CliError> {
    let path = resolve_cache_db()?;
    let cache = Cache::open(&path).map_err(|e| CliError::error(format!("open cache: {e}")))?;
    // Ask for a few extras so OTP / short skips still leave room.
    let msgs = cache
        .recent_from_me(limit.saturating_mul(2).max(limit))
        .map_err(|e| CliError::error(format!("scan cache: {e}")))?;
    let iter = msgs
        .iter()
        .map(|m| (m.chat_guid.as_str(), m.text.as_str(), m.sent_ms));
    backfill_from_outgoing(iter, limit).map_err(|e| CliError::error(format!("backfill: {e}")))
}

fn resolve_cache_db() -> Result<std::path::PathBuf, CliError> {
    let data = data_dir();
    if let Ok(Some(cfg)) = Config::load() {
        if let Some(ref id) = cfg.server_id {
            if !id.is_empty() {
                let p = data.join(format!("{id}.db"));
                if p.is_file() {
                    return Ok(p);
                }
            }
        }
    }
    // Fall back to the largest *.db in the data dir (usual single-server case).
    let mut best: Option<(u64, std::path::PathBuf)> = None;
    let rd = std::fs::read_dir(&data).map_err(|e| {
        CliError::error(format!(
            "no sync cache under {} ({e}); open tm-gui once to sync",
            data.display()
        ))
    })?;
    for ent in rd.flatten() {
        let path = ent.path();
        if path.extension().and_then(|e| e.to_str()) != Some("db") {
            continue;
        }
        let len = ent.metadata().map(|m| m.len()).unwrap_or(0);
        match &best {
            Some((n, _)) if *n >= len => {}
            _ => best = Some((len, path)),
        }
    }
    best.map(|(_, p)| p).ok_or_else(|| {
        CliError::error(format!(
            "no sync cache under {}; open tm-gui once to sync",
            data.display()
        ))
    })
}

fn profile_json(profile: &ToneProfile) -> serde_json::Value {
    json!({
        "dimensions": dims_json(&profile.dimensions),
        "manual_overrides": overrides_json(&profile.manual_overrides),
        "effective": dims_json(&effective_dimensions(profile)),
        "mining_paused": profile.mining_paused,
        "sample_count": profile.sample_count,
        "example_count": profile.examples.len(),
        "updated_ms": profile.updated_ms,
    })
}

fn dims_json(d: &ToneDimensions) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for key in TONE_KEYS {
        map.insert((*key).into(), json!(dimension_str(d, key)));
    }
    serde_json::Value::Object(map)
}

fn overrides_json(over: &ToneOverrides) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for key in TONE_KEYS {
        let v = override_str(over, key);
        if !v.trim().is_empty() {
            map.insert((*key).into(), json!(v));
        }
    }
    serde_json::Value::Object(map)
}

fn format_text(cmd: Option<&ToneCmd>, value: &serde_json::Value) -> String {
    match cmd {
        None | Some(ToneCmd::Show) => format_show(value),
        Some(ToneCmd::Set { key, .. }) => format!("Override set: {key}"),
        Some(ToneCmd::Clear) => "Tone overrides cleared.".into(),
        Some(ToneCmd::Pause) => "Tone mining paused.".into(),
        Some(ToneCmd::Resume) => "Tone mining resumed.".into(),
        Some(ToneCmd::Backfill { .. }) => {
            let added = value["added"].as_u64().unwrap_or(0);
            let considered = value["considered"].as_u64().unwrap_or(0);
            format!("Backfilled {added} sample(s) from {considered} outbound message(s).")
        }
    }
}

fn format_show(value: &serde_json::Value) -> String {
    let mut lines = vec![format!(
        "mining_paused: {}  samples: {}  examples: {}  updated_ms: {}",
        value["mining_paused"], value["sample_count"], value["example_count"], value["updated_ms"]
    )];
    lines.push("dimensions:".into());
    lines.extend(dims_lines(value.get("dimensions")));
    let overrides = dims_lines(value.get("manual_overrides"));
    if !overrides.is_empty() {
        lines.push("manual_overrides:".into());
        lines.extend(overrides);
    }
    lines.join("\n")
}

fn dims_lines(obj: Option<&serde_json::Value>) -> Vec<String> {
    let Some(o) = obj else {
        return Vec::new();
    };
    TONE_KEYS
        .iter()
        .filter_map(|k| {
            let v = o.get(*k)?.as_str()?;
            if v.trim().is_empty() {
                None
            } else {
                Some(format!("  {k}: {v}"))
            }
        })
        .collect()
}
