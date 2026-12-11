//! `tm config` — path, redacted values, and env overrides. Never prints a raw token.

use serde::Serialize;
use tm_client::{data_dir, Config};

use crate::ui::bootstrap_theme;

use super::common::{env_active, fail, print_json, print_text, CliError};

#[derive(Debug, Serialize)]
pub(crate) struct EnvOverrides {
    #[serde(rename = "TM_SERVER")]
    pub(crate) tm_server: bool,
    #[serde(rename = "TM_TOKEN")]
    pub(crate) tm_token: bool,
    #[serde(rename = "TM_CONFIG_DIR")]
    pub(crate) tm_config_dir: bool,
    #[serde(rename = "TM_DATA_DIR")]
    pub(crate) tm_data_dir: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct ConfigReport {
    pub path: String,
    pub data_dir: String,
    pub configured: bool,
    pub env: EnvOverrides,
    pub server_url: Option<String>,
    pub server_id: Option<String>,
    pub server_name: Option<String>,
    pub device_name: Option<String>,
    /// True when a token or `token_cmd` is configured. The secret itself is omitted.
    pub token_present: bool,
    pub token_cmd: Option<String>,
    /// [`Config::redacted`] output, which masks the token.
    pub redacted: Option<String>,
    /// Theme name from config (`theme` key / `TM_THEME`).
    pub theme: Option<String>,
    /// Layout density percent from config (`ui_scale` / `TM_UI_SCALE`).
    pub ui_scale: u8,
    /// Terminal font size in points (`font_size` / `TM_FONT_SIZE`), if set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    /// Chat-list noise filter (`all` / `hide` / `only`).
    pub noise_filter: String,
    pub favorite_count: usize,
    pub ai_enabled: bool,
    pub ai_configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_draft_model: Option<String>,
    /// Resolved theme after load (built-in or file).
    pub theme_active: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme_warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme_path: Option<String>,
}

pub async fn run(json_mode: bool) -> anyhow::Result<()> {
    let report = match load_report() {
        Ok(report) => report,
        Err(err) => fail(err.exit, &err.message, json_mode),
    };
    if json_mode {
        if let Err(err) = print_json(&report) {
            fail(err.exit, &err.message, true);
        }
    } else if let Err(err) = print_text(&format_report(&report)) {
        fail(err.exit, &err.message, false);
    }
    Ok(())
}

pub(crate) fn load_report() -> Result<ConfigReport, CliError> {
    let path = Config::path();
    let cfg = Config::load().map_err(super::common::from_client)?;
    let env = EnvOverrides {
        tm_server: env_active("TM_SERVER"),
        tm_token: env_active("TM_TOKEN"),
        tm_config_dir: env_active("TM_CONFIG_DIR"),
        tm_data_dir: env_active("TM_DATA_DIR"),
    };
    let data = data_dir();
    Ok(match cfg {
        Some(cfg) => {
            let loaded = bootstrap_theme(cfg.theme.as_deref());
            ConfigReport {
                path: path.display().to_string(),
                data_dir: data.display().to_string(),
                configured: true,
                token_present: cfg.token.as_ref().is_some_and(|t| !t.is_empty())
                    || cfg.token_cmd.is_some(),
                token_cmd: cfg.token_cmd.clone(),
                server_url: Some(cfg.server_url.clone()),
                server_id: cfg.server_id.clone(),
                server_name: cfg.server_name.clone(),
                device_name: cfg.device_name.clone(),
                redacted: Some(cfg.redacted()),
                theme: cfg.theme.clone(),
                ui_scale: cfg.ui_scale,
                font_size: cfg.font_size,
                noise_filter: cfg.noise_filter.as_str().to_string(),
                favorite_count: cfg.favorite_guids.len(),
                ai_enabled: cfg.ai_enabled(),
                ai_configured: cfg.ai.as_ref().is_some_and(|a| a.has_credentials()),
                ai_model: cfg.ai.as_ref().map(|a| a.effective_model()),
                ai_draft_model: cfg.ai.as_ref().map(|a| a.effective_draft_model()),
                theme_active: loaded.theme.name,
                theme_warning: loaded.warning,
                theme_path: loaded.theme.path.map(|p| p.display().to_string()),
                env,
            }
        }
        None => {
            let loaded = bootstrap_theme(None);
            ConfigReport {
                path: path.display().to_string(),
                data_dir: data.display().to_string(),
                configured: false,
                env,
                server_url: None,
                server_id: None,
                server_name: None,
                device_name: None,
                token_present: false,
                token_cmd: None,
                redacted: None,
                theme: None,
                ui_scale: tm_client::default_ui_scale(),
                font_size: None,
                noise_filter: tm_client::NoiseFilterMode::default().as_str().to_string(),
                favorite_count: 0,
                ai_enabled: false,
                ai_configured: false,
                ai_model: None,
                ai_draft_model: None,
                theme_active: loaded.theme.name,
                theme_warning: loaded.warning,
                theme_path: loaded.theme.path.map(|p| p.display().to_string()),
            }
        }
    })
}

fn format_report(report: &ConfigReport) -> String {
    let mut lines = vec![
        format!("path: {}", report.path),
        format!("data_dir: {}", report.data_dir),
        format!(
            "env: TM_SERVER={} TM_TOKEN={} TM_CONFIG_DIR={} TM_DATA_DIR={}",
            on_off(report.env.tm_server),
            on_off(report.env.tm_token),
            on_off(report.env.tm_config_dir),
            on_off(report.env.tm_data_dir),
        ),
    ];
    if let Some(redacted) = &report.redacted {
        lines.push(redacted.clone());
    } else {
        lines.push("not configured; run `tm connect`".to_string());
    }
    lines.push(format!(
        "theme: {} (active: {})",
        report.theme.as_deref().unwrap_or("default"),
        report.theme_active
    ));
    lines.push(format!("ui_scale: {}%", report.ui_scale));
    if let Some(pt) = report.font_size {
        lines.push(format!("font_size: {pt}pt"));
    }
    lines.push(format!("noise_filter: {}", report.noise_filter));
    lines.push(format!("favorites: {}", report.favorite_count));
    lines.push(format!(
        "ai: enabled={} configured={} model={} draft_model={}",
        report.ai_enabled,
        report.ai_configured,
        report.ai_model.as_deref().unwrap_or("-"),
        report.ai_draft_model.as_deref().unwrap_or("-")
    ));
    if let Some(w) = &report.theme_warning {
        lines.push(format!("theme warning: {w}"));
    }
    lines.join("\n")
}

fn on_off(active: bool) -> &'static str {
    if active {
        "set"
    } else {
        "unset"
    }
}
