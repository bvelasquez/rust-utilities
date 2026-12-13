//! Client configuration paths and persistence.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::{ClientError, Result};

/// Chat-list filter for 2FA / bank / short-code “noise” conversations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NoiseFilterMode {
    /// Show every chat.
    All,
    /// Hide chats that look like OTP / bank short-codes (default).
    #[default]
    Hide,
    /// Show only those noise chats.
    Only,
}

impl NoiseFilterMode {
    pub fn cycle(self) -> Self {
        match self {
            Self::All => Self::Hide,
            Self::Hide => Self::Only,
            Self::Only => Self::All,
        }
    }

    pub fn toast_label(self) -> &'static str {
        match self {
            Self::All => "Noise: off",
            Self::Hide => "Noise: hide",
            Self::Only => "Noise: only",
        }
    }

    /// Compact status-bar label; `None` when showing everything.
    pub fn status_label(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Hide => Some("Noise:hide"),
            Self::Only => Some("Noise:only"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Hide => "hide",
            Self::Only => "only",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub server_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_cmd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    /// Active UI theme name (`telegram-dark`, `telegram-light`, `high-contrast`,
    /// or a file under `~/.config/tm/themes/<name>.yaml`). Override with `TM_THEME`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Optional layout density percent (75/100/125/150). Prefer `font_size` for
    /// actual glyph size in kitty/iTerm.
    #[serde(default = "default_ui_scale")]
    pub ui_scale: u8,
    /// Terminal font size in points (kitty via remote control, or iTerm2 OSC).
    /// Changed live with `+`/`-` (or `Ctrl-+` / `Ctrl--`) and restored on startup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    /// Chat-list noise filter (`all` / `hide` / `only`). Cycled with `f` in the TUI.
    #[serde(default)]
    pub noise_filter: NoiseFilterMode,
    /// Chat GUIDs pinned to the top of the list (client-local).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub favorite_guids: Vec<String>,
    /// Chat GUIDs manually marked as noise (client-local; unioned with OTP heuristics).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub noise_guids: Vec<String>,
    /// Needs You triage prefs + dismissals (client-local).
    #[serde(default)]
    pub needs_you: NeedsYouConfig,
    /// Optional OpenAI-compatible AI assistant settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiConfig>,
}

/// Client-local Needs You filters and dismissals (`[needs_you]` in config.toml).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeedsYouConfig {
    #[serde(default = "default_true")]
    pub show_waiting: bool,
    #[serde(default = "default_true")]
    pub show_promised: bool,
    #[serde(default)]
    pub show_cold: bool,
    #[serde(default)]
    pub show_noise: bool,
    /// Max age in days; `0` means no limit. Default 14.
    #[serde(default = "default_needs_you_max_age_days")]
    pub max_age_days: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dismissals: Vec<NeedsYouDismissal>,
}

impl Default for NeedsYouConfig {
    fn default() -> Self {
        Self {
            show_waiting: true,
            show_promised: true,
            show_cold: false,
            show_noise: false,
            max_age_days: default_needs_you_max_age_days(),
            dismissals: Vec::new(),
        }
    }
}

fn default_needs_you_max_age_days() -> u32 {
    14
}

/// How a chat was dismissed from Needs You.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NeedsYouDismissMode {
    /// Hidden until `last_activity_ms` advances past `activity_ms`.
    Snooze,
    /// Hidden until cleared.
    Ignore,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeedsYouDismissal {
    pub guid: String,
    pub mode: NeedsYouDismissMode,
    /// Chat `last_activity_ms` when dismissed (snooze compares against this).
    pub activity_ms: i64,
}

impl NeedsYouConfig {
    pub fn kind_enabled(&self, kind: NeedsYouKindKey) -> bool {
        match kind {
            NeedsYouKindKey::Waiting => self.show_waiting,
            NeedsYouKindKey::Promised => self.show_promised,
            NeedsYouKindKey::Cold => self.show_cold,
            NeedsYouKindKey::Noise => self.show_noise,
        }
    }

    pub fn set_kind_enabled(&mut self, kind: NeedsYouKindKey, on: bool) {
        match kind {
            NeedsYouKindKey::Waiting => self.show_waiting = on,
            NeedsYouKindKey::Promised => self.show_promised = on,
            NeedsYouKindKey::Cold => self.show_cold = on,
            NeedsYouKindKey::Noise => self.show_noise = on,
        }
    }

    pub fn toggle_kind(&mut self, kind: NeedsYouKindKey) {
        self.set_kind_enabled(kind, !self.kind_enabled(kind));
    }

    /// Cycle age presets: 3 → 7 → 14 → 30 → 0 (all) → 3 …
    pub fn cycle_max_age(&mut self, forward: bool) {
        const PRESETS: [u32; 5] = [3, 7, 14, 30, 0];
        let idx = PRESETS
            .iter()
            .position(|&d| d == self.max_age_days)
            .unwrap_or(2);
        let next = if forward {
            (idx + 1) % PRESETS.len()
        } else {
            (idx + PRESETS.len() - 1) % PRESETS.len()
        };
        self.max_age_days = PRESETS[next];
    }

    pub fn age_label(&self) -> String {
        if self.max_age_days == 0 {
            "All".into()
        } else {
            format!("{}d", self.max_age_days)
        }
    }

    pub fn dismissal(&self, guid: &str) -> Option<&NeedsYouDismissal> {
        self.dismissals.iter().find(|d| d.guid == guid)
    }

    pub fn upsert_dismissal(&mut self, dismiss: NeedsYouDismissal) {
        if let Some(existing) = self.dismissals.iter_mut().find(|d| d.guid == dismiss.guid) {
            *existing = dismiss;
        } else {
            self.dismissals.push(dismiss);
        }
    }

    pub fn clear_dismissal(&mut self, guid: &str) -> bool {
        let before = self.dismissals.len();
        self.dismissals.retain(|d| d.guid != guid);
        self.dismissals.len() != before
    }

    /// True when this chat should stay off the radar given current activity.
    pub fn is_dismissed(&self, guid: &str, last_activity_ms: i64) -> bool {
        match self.dismissal(guid) {
            Some(d) if matches!(d.mode, NeedsYouDismissMode::Ignore) => true,
            Some(d) if matches!(d.mode, NeedsYouDismissMode::Snooze) => {
                last_activity_ms <= d.activity_ms
            }
            _ => false,
        }
    }
}

/// Kind keys for Needs You chips / config toggles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NeedsYouKindKey {
    Waiting,
    Promised,
    Cold,
    Noise,
}

impl NeedsYouKindKey {
    pub fn all() -> [Self; 4] {
        [Self::Waiting, Self::Promised, Self::Cold, Self::Noise]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting",
            Self::Promised => "Promised",
            Self::Cold => "Cold",
            Self::Noise => "Noise",
        }
    }
}

/// OpenAI-compatible chat completions settings (`[ai]` in config.toml).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiConfig {
    /// Master switch; when false the TUI never calls the API.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Base URL ending before `/chat/completions` (e.g. `https://api.openai.com/v1`).
    #[serde(default = "default_ai_base_url")]
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Shell command that prints the API key (preferred over storing `api_key`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_cmd: Option<String>,
    #[serde(default = "default_ai_model")]
    pub model: String,
    /// Faster model for on-demand draft critique (composer Ctrl-G).
    #[serde(default = "default_ai_draft_model")]
    pub draft_model: String,
    /// Last N messages included in each analysis request.
    #[serde(default = "default_ai_message_window")]
    pub message_window: u32,
    /// Re-run analysis when new messages arrive for the open chat.
    #[serde(default = "default_true")]
    pub auto_refresh: bool,
    /// Quiet time after the last inbound message before auto AI/Feel refresh (ms).
    /// Coalesces bursts; manual `a`/`e` ignore this.
    #[serde(default = "default_ai_auto_refresh_settle_ms")]
    pub auto_refresh_settle_ms: u64,
    /// Minimum gap between successful auto AI/Feel refreshes (ms). Manual bypasses.
    #[serde(default = "default_ai_auto_refresh_min_interval_ms")]
    pub auto_refresh_min_interval_ms: u64,
    /// Whether the sticky AI strip starts visible (`a` toggles; persisted).
    #[serde(default = "default_true")]
    pub strip_visible: bool,
}

fn default_true() -> bool {
    true
}

fn default_ai_base_url() -> String {
    "https://api.openai.com/v1".into()
}

fn default_ai_model() -> String {
    "gpt-4o-mini".into()
}

fn default_ai_draft_model() -> String {
    "groq/openai/gpt-oss-20b".into()
}

fn default_ai_message_window() -> u32 {
    40
}

fn default_ai_auto_refresh_settle_ms() -> u64 {
    4_000
}

fn default_ai_auto_refresh_min_interval_ms() -> u64 {
    20_000
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            base_url: default_ai_base_url(),
            api_key: None,
            api_key_cmd: None,
            model: default_ai_model(),
            draft_model: default_ai_draft_model(),
            message_window: default_ai_message_window(),
            auto_refresh: true,
            auto_refresh_settle_ms: default_ai_auto_refresh_settle_ms(),
            auto_refresh_min_interval_ms: default_ai_auto_refresh_min_interval_ms(),
            strip_visible: true,
        }
    }
}

impl AiConfig {
    pub fn resolve_api_key(&self) -> Result<String> {
        if let Ok(env) = std::env::var("TM_AI_API_KEY") {
            let t = env.trim().to_string();
            if !t.is_empty() {
                return Ok(t);
            }
        }
        if let Some(ref t) = self.api_key {
            if !t.is_empty() {
                return Ok(t.clone());
            }
        }
        if let Some(ref cmd) = self.api_key_cmd {
            let output = Command::new("sh")
                .arg("-c")
                .arg(cmd)
                .output()
                .map_err(|e| ClientError::Config(format!("ai.api_key_cmd failed to run: {e}")))?;
            if !output.status.success() {
                return Err(ClientError::Config(
                    "ai.api_key_cmd exited with non-zero status".into(),
                ));
            }
            let token = String::from_utf8(output.stdout)
                .map_err(|e| ClientError::Config(format!("ai.api_key_cmd stdout not UTF-8: {e}")))?
                .trim()
                .to_string();
            if token.is_empty() {
                return Err(ClientError::Config(
                    "ai.api_key_cmd produced empty output".into(),
                ));
            }
            return Ok(token);
        }
        Err(ClientError::Config(
            "no AI API key (set [ai].api_key, api_key_cmd, or TM_AI_API_KEY)".into(),
        ))
    }

    /// True when a key source is configured (does not execute `api_key_cmd`).
    pub fn has_credentials(&self) -> bool {
        if std::env::var("TM_AI_API_KEY")
            .ok()
            .is_some_and(|s| !s.trim().is_empty())
        {
            return true;
        }
        if self.api_key.as_ref().is_some_and(|s| !s.is_empty()) {
            return true;
        }
        self.api_key_cmd
            .as_ref()
            .is_some_and(|s| !s.trim().is_empty())
    }

    pub fn effective_base_url(&self) -> String {
        std::env::var("TM_AI_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.base_url.clone())
    }

    pub fn effective_model(&self) -> String {
        std::env::var("TM_AI_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.model.clone())
    }

    pub fn effective_draft_model(&self) -> String {
        std::env::var("TM_AI_DRAFT_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if self.draft_model.trim().is_empty() {
                    default_ai_draft_model()
                } else {
                    self.draft_model.clone()
                }
            })
    }
}

/// Default layout density (100% = theme defaults).
pub fn default_ui_scale() -> u8 {
    100
}

/// Snap to the nearest supported zoom step.
pub fn clamp_ui_scale(value: u8) -> u8 {
    const STEPS: [u8; 4] = [75, 100, 125, 150];
    let mut best = STEPS[0];
    let mut best_dist = value.abs_diff(best);
    for step in STEPS.into_iter().skip(1) {
        let dist = value.abs_diff(step);
        if dist < best_dist {
            best = step;
            best_dist = dist;
        }
    }
    best
}

pub fn zoom_in_scale(current: u8) -> u8 {
    let cur = clamp_ui_scale(current);
    match cur {
        75 => 100,
        100 => 125,
        125 => 150,
        _ => 150,
    }
}

pub fn zoom_out_scale(current: u8) -> u8 {
    let cur = clamp_ui_scale(current);
    match cur {
        150 => 125,
        125 => 100,
        100 => 75,
        _ => 75,
    }
}

impl Config {
    pub fn load() -> Result<Option<Config>> {
        let path = Self::path();
        let mut cfg: Option<Config> = if path.is_file() {
            let raw = std::fs::read_to_string(&path)
                .map_err(|e| ClientError::Config(format!("read {}: {e}", path.display())))?;
            Some(toml::from_str(&raw).map_err(|e| ClientError::Config(e.to_string()))?)
        } else {
            None
        };

        let env_url = std::env::var("TM_SERVER").ok();
        let env_token = std::env::var("TM_TOKEN").ok();

        if cfg.is_none() {
            if let (Some(url), Some(token)) = (&env_url, &env_token) {
                cfg = Some(Config {
                    server_url: url.clone(),
                    token: Some(token.clone()),
                    token_cmd: None,
                    server_id: None,
                    server_name: None,
                    device_name: None,
                    theme: None,
                    ui_scale: default_ui_scale(),
                    font_size: None,
                    noise_filter: NoiseFilterMode::default(),
                    favorite_guids: Vec::new(),
                    noise_guids: Vec::new(),
                    needs_you: NeedsYouConfig::default(),
                    ai: None,
                });
            }
        }

        if let Some(ref mut c) = cfg {
            if let Some(url) = env_url {
                c.server_url = url;
            }
            if let Some(token) = env_token {
                c.token = Some(token);
            }
            if let Ok(theme) = std::env::var("TM_THEME") {
                if !theme.is_empty() {
                    c.theme = Some(theme);
                }
            }
            if let Ok(scale) = std::env::var("TM_UI_SCALE") {
                if let Ok(n) = scale.parse::<u8>() {
                    c.ui_scale = clamp_ui_scale(n);
                }
            } else {
                c.ui_scale = clamp_ui_scale(c.ui_scale);
            }
            if let Ok(fs) = std::env::var("TM_FONT_SIZE") {
                if let Ok(n) = fs.parse::<f32>() {
                    c.font_size = Some(n.clamp(8.0, 48.0));
                }
            }
            apply_ai_env_overrides(c);
        }

        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path();
        let dir = path
            .parent()
            .ok_or_else(|| ClientError::Config("invalid config path".into()))?;
        std::fs::create_dir_all(dir)
            .map_err(|e| ClientError::Config(format!("create config dir: {e}")))?;
        set_dir_mode(dir, 0o700)?;

        let data = toml::to_string_pretty(self).map_err(|e| ClientError::Config(e.to_string()))?;
        write_atomic(&path, data.as_bytes(), 0o600)?;
        Ok(())
    }

    pub fn path() -> PathBuf {
        config_dir().join("config.toml")
    }

    pub fn resolve_token(&self) -> Result<String> {
        if let Some(ref t) = self.token {
            if !t.is_empty() {
                return Ok(t.clone());
            }
        }
        if let Some(ref cmd) = self.token_cmd {
            let output = Command::new("sh")
                .arg("-c")
                .arg(cmd)
                .output()
                .map_err(|e| ClientError::Config(format!("token_cmd failed to run: {e}")))?;
            if !output.status.success() {
                return Err(ClientError::Config(
                    "token_cmd exited with non-zero status".into(),
                ));
            }
            let token = String::from_utf8(output.stdout)
                .map_err(|e| ClientError::Config(format!("token_cmd stdout not UTF-8: {e}")))?
                .trim()
                .to_string();
            if token.is_empty() {
                return Err(ClientError::Config(
                    "token_cmd produced empty output".into(),
                ));
            }
            return Ok(token);
        }
        Err(ClientError::Config(
            "no token or token_cmd configured".into(),
        ))
    }

    pub fn redacted(&self) -> String {
        let mut lines = vec![format!("server_url = {}", self.server_url)];
        if let Some(ref id) = self.server_id {
            lines.push(format!("server_id = {id}"));
        }
        if let Some(ref name) = self.server_name {
            lines.push(format!("server_name = {name}"));
        }
        if let Some(ref name) = self.device_name {
            lines.push(format!("device_name = {name}"));
        }
        if let Some(ref theme) = self.theme {
            lines.push(format!("theme = {theme}"));
        }
        lines.push(format!("ui_scale = {}", self.ui_scale));
        if let Some(pt) = self.font_size {
            lines.push(format!("font_size = {pt}"));
        }
        lines.push(format!("noise_filter = {}", self.noise_filter.as_str()));
        if !self.favorite_guids.is_empty() {
            lines.push(format!(
                "favorite_guids = {} chats",
                self.favorite_guids.len()
            ));
        }
        if !self.noise_guids.is_empty() {
            lines.push(format!("noise_guids = {} chats", self.noise_guids.len()));
        }
        lines.push(format!(
            "needs_you.age = {} kinds=W{}P{}C{}N{} dismissals={}",
            self.needs_you.age_label(),
            self.needs_you.show_waiting as u8,
            self.needs_you.show_promised as u8,
            self.needs_you.show_cold as u8,
            self.needs_you.show_noise as u8,
            self.needs_you.dismissals.len()
        ));
        if self.token.is_some() || self.token_cmd.is_some() {
            if let Some(t) = &self.token {
                lines.push(format!("token = {}", redact_token(t)));
            } else if let Some(cmd) = &self.token_cmd {
                lines.push(format!("token_cmd = {cmd} (runs at runtime)"));
            }
        }
        if let Some(ref ai) = self.ai {
            lines.push(format!("ai.enabled = {}", ai.enabled));
            lines.push(format!("ai.base_url = {}", ai.effective_base_url()));
            lines.push(format!("ai.model = {}", ai.effective_model()));
            lines.push(format!("ai.draft_model = {}", ai.effective_draft_model()));
            lines.push(format!("ai.message_window = {}", ai.message_window));
            lines.push(format!("ai.auto_refresh = {}", ai.auto_refresh));
            lines.push(format!(
                "ai.auto_refresh_settle_ms = {}",
                ai.auto_refresh_settle_ms
            ));
            lines.push(format!(
                "ai.auto_refresh_min_interval_ms = {}",
                ai.auto_refresh_min_interval_ms
            ));
            lines.push(format!("ai.strip_visible = {}", ai.strip_visible));
            if ai.api_key.is_some() {
                lines.push(format!(
                    "ai.api_key = {}",
                    redact_token(ai.api_key.as_deref().unwrap_or(""))
                ));
            } else if let Some(cmd) = &ai.api_key_cmd {
                lines.push(format!("ai.api_key_cmd = {cmd} (runs at runtime)"));
            } else if std::env::var("TM_AI_API_KEY").is_ok() {
                lines.push("ai.api_key = (TM_AI_API_KEY)".into());
            }
        }
        lines.join("\n")
    }

    pub fn is_favorite(&self, guid: &str) -> bool {
        self.favorite_guids.iter().any(|g| g == guid)
    }

    pub fn toggle_favorite(&mut self, guid: &str) -> bool {
        if let Some(pos) = self.favorite_guids.iter().position(|g| g == guid) {
            self.favorite_guids.remove(pos);
            false
        } else {
            self.favorite_guids.push(guid.to_string());
            true
        }
    }

    pub fn is_noise_marked(&self, guid: &str) -> bool {
        self.noise_guids.iter().any(|g| g == guid)
    }

    /// Returns true if the chat is now marked as noise.
    pub fn toggle_noise(&mut self, guid: &str) -> bool {
        if let Some(pos) = self.noise_guids.iter().position(|g| g == guid) {
            self.noise_guids.remove(pos);
            false
        } else {
            self.noise_guids.push(guid.to_string());
            true
        }
    }

    /// AI section when present and enabled in config (credentials may still be missing).
    pub fn ai_enabled(&self) -> bool {
        self.ai.as_ref().is_some_and(|a| a.enabled)
    }
}

fn apply_ai_env_overrides(c: &mut Config) {
    let wants_ai = c.ai.is_some()
        || std::env::var("TM_AI_API_KEY").is_ok()
        || std::env::var("TM_AI_BASE_URL").is_ok()
        || std::env::var("TM_AI_MODEL").is_ok()
        || std::env::var("TM_AI_DRAFT_MODEL").is_ok();
    if !wants_ai {
        return;
    }
    let ai = c.ai.get_or_insert_with(AiConfig::default);
    if let Ok(url) = std::env::var("TM_AI_BASE_URL") {
        if !url.trim().is_empty() {
            ai.base_url = url;
        }
    }
    if let Ok(model) = std::env::var("TM_AI_MODEL") {
        if !model.trim().is_empty() {
            ai.model = model;
        }
    }
    if let Ok(model) = std::env::var("TM_AI_DRAFT_MODEL") {
        if !model.trim().is_empty() {
            ai.draft_model = model;
        }
    }
}

pub fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("TM_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    if let Ok(home) = std::env::var("XDG_CONFIG_HOME") {
        return PathBuf::from(home).join("tm");
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("tm")
}

pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("TM_DATA_DIR") {
        return PathBuf::from(dir);
    }
    if let Ok(home) = std::env::var("XDG_DATA_HOME") {
        return PathBuf::from(home).join("tm");
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("tm")
}

fn redact_token(token: &str) -> String {
    if token.len() <= 8 {
        return "tm_…".to_string();
    }
    let suffix = &token[token.len().saturating_sub(4)..];
    format!("tm_…{suffix}")
}

fn write_atomic(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| ClientError::Config("invalid path".into()))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| ClientError::Config("invalid path".into()))?;
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .map_err(|e| ClientError::Config(format!("write temp config: {e}")))?;
    file.write_all(contents)
        .map_err(|e| ClientError::Config(format!("write temp config: {e}")))?;
    file.sync_all()
        .map_err(|e| ClientError::Config(format!("write temp config: {e}")))?;
    drop(file);
    set_file_mode(&tmp, mode)?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        ClientError::Config(format!("rename config: {e}"))
    })?;
    Ok(())
}

#[cfg(unix)]
fn set_file_mode(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let perms = std::fs::Permissions::from_mode(mode);
    std::fs::set_permissions(path, perms)
        .map_err(|e| ClientError::Config(format!("chmod {}: {e}", path.display())))
}

#[cfg(unix)]
fn set_dir_mode(path: &Path, mode: u32) -> Result<()> {
    set_file_mode(path, mode)
}

#[cfg(not(unix))]
fn set_file_mode(_path: &Path, _mode: u32) -> Result<()> {
    Ok(())
}

#[cfg(not(unix))]
fn set_dir_mode(_path: &Path, _mode: u32) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_config_serde_defaults_include_refresh_timing() {
        let ai: AiConfig = toml::from_str(
            r#"
            enabled = true
            "#,
        )
        .unwrap();
        assert!(ai.auto_refresh);
        assert_eq!(ai.auto_refresh_settle_ms, 4_000);
        assert_eq!(ai.auto_refresh_min_interval_ms, 20_000);
    }
}
