//! YAML-driven Telegram-inspired theme system.
//!
//! Built-ins: `telegram-dark` (default), `telegram-light`, `high-contrast`.
//! User overrides: `~/.config/tm/theme.yaml`, or `~/.config/tm/themes/<name>.yaml`
//! selected by `theme` in config.toml / `TM_THEME`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

use ratatui::style::{Color, Modifier, Style};
use serde::{Deserialize, Serialize};

static THEME: OnceLock<Theme> = OnceLock::new();
/// Runtime layout zoom percent (75/100/125/150). Glyph size stays with the terminal.
static UI_SCALE: AtomicU8 = AtomicU8::new(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BorderStyleKind {
    #[default]
    Rounded,
    Plain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    #[default]
    Comfortable,
    Compact,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeFile {
    pub name: String,
    pub colors: ThemeColors,
    pub border: BorderStyleKind,
    pub density: Density,
    pub bubble_max_width_pct: u16,
    pub list_width_pct: u16,
    pub reduced_motion: bool,
}

impl Default for ThemeFile {
    fn default() -> Self {
        telegram_dark_file()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeColors {
    pub bg: String,
    pub surface: String,
    pub text: String,
    pub muted: String,
    pub accent: String,
    pub accent_fg: String,
    pub outgoing_bubble: String,
    pub outgoing_fg: String,
    pub incoming_bubble: String,
    pub incoming_fg: String,
    pub unread_badge: String,
    pub unread_fg: String,
    pub border: String,
    pub border_focused: String,
    pub ok: String,
    pub warn: String,
    pub err: String,
    pub header_bg: String,
    #[serde(default = "default_ai_strip_bg")]
    pub ai_strip_bg: String,
    #[serde(default = "default_ai_chip_bg")]
    pub ai_chip_bg: String,
    #[serde(default = "default_favorite")]
    pub favorite: String,
}

fn default_ai_strip_bg() -> String {
    "#1C2733".into()
}
fn default_ai_chip_bg() -> String {
    "#2B5278".into()
}
fn default_favorite() -> String {
    "#E5A219".into()
}

impl Default for ThemeColors {
    fn default() -> Self {
        telegram_dark_file().colors
    }
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub name: String,
    pub path: Option<PathBuf>,
    pub no_color: bool,
    pub truecolor: bool,
    pub border: BorderStyleKind,
    pub density: Density,
    pub bubble_max_width_pct: u16,
    pub list_width_pct: u16,
    pub reduced_motion: bool,
    pub bg: Color,
    pub surface: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_fg: Color,
    pub outgoing_bubble: Color,
    pub outgoing_fg: Color,
    pub incoming_bubble: Color,
    pub incoming_fg: Color,
    pub unread_badge: Color,
    pub unread_fg: Color,
    pub border_color: Color,
    pub border_focused: Color,
    pub ok: Color,
    pub warn: Color,
    pub err: Color,
    pub header_bg: Color,
    pub ai_strip_bg: Color,
    pub ai_chip_bg: Color,
    pub favorite: Color,
}

impl Theme {
    /// Process-wide theme. Call [`Theme::load`] once at startup before draw.
    pub fn current() -> &'static Theme {
        THEME.get_or_init(|| load_theme(None).theme)
    }

    /// Install a theme for this process (idempotent: first call wins).
    pub fn install(theme: Theme) -> &'static Theme {
        THEME.get_or_init(|| theme)
    }

    pub fn detect() -> &'static Theme {
        Self::current()
    }

    pub fn list_row_height(&self) -> u16 {
        // Keep the chat list dense: title + preview share two rows.
        // (ui_scale no longer inflates list rows — use font_size for glyph size.)
        match self.density {
            Density::Comfortable | Density::Compact => 2,
        }
    }

    /// Extra blank rows between bubbles (comfortable density only).
    pub fn bubble_gap_rows(&self) -> usize {
        let base = match self.density {
            Density::Comfortable => 1,
            Density::Compact => 0,
        };
        if ui_scale() >= 150 {
            base + 1
        } else {
            base
        }
    }

    /// Spaces of padding inside each bubble edge.
    pub fn bubble_inner_pad(&self) -> u16 {
        match ui_scale() {
            0..=100 => 2,
            101..=125 => 3,
            _ => 4,
        }
    }

    /// Outer margin from the pane edge to the bubble.
    pub fn bubble_side_gutter(&self) -> u16 {
        match ui_scale() {
            0..=100 => 1,
            _ => 2,
        }
    }

    pub fn block_borders(&self) -> ratatui::widgets::Borders {
        ratatui::widgets::Borders::ALL
    }

    pub fn border_type(&self) -> ratatui::widgets::BorderType {
        match self.border {
            BorderStyleKind::Rounded => ratatui::widgets::BorderType::Rounded,
            BorderStyleKind::Plain => ratatui::widgets::BorderType::Plain,
        }
    }

    pub fn style_text(&self) -> Style {
        if self.no_color {
            Style::default()
        } else {
            Style::default().fg(self.text).bg(self.bg)
        }
    }

    pub fn style_muted(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.muted).bg(self.bg)
        }
    }

    pub fn style_accent(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.accent)
        }
    }

    pub fn style_title(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.text)
                .bg(self.bg)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub fn style_selected_row(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.text)
                .bg(self.surface)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub fn style_list_row(&self) -> Style {
        if self.no_color {
            Style::default()
        } else {
            Style::default().fg(self.text).bg(self.bg)
        }
    }

    pub fn style_outgoing_bubble(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default()
                .fg(self.outgoing_fg)
                .bg(self.outgoing_bubble)
        }
    }

    pub fn style_incoming_bubble(&self) -> Style {
        if self.no_color {
            Style::default()
        } else {
            Style::default()
                .fg(self.incoming_fg)
                .bg(self.incoming_bubble)
        }
    }

    pub fn style_unread_badge(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.unread_fg)
                .bg(self.unread_badge)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub fn style_ok(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.ok)
        }
    }

    pub fn style_warn(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::UNDERLINED)
        } else {
            Style::default().fg(self.warn)
        }
    }

    pub fn style_err(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().fg(self.err)
        }
    }

    pub fn style_dim_focus(&self) -> Style {
        self.style_muted()
    }

    pub fn style_border(&self, focused: bool) -> Style {
        if self.no_color {
            if focused {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default().add_modifier(Modifier::DIM)
            }
        } else if focused {
            Style::default().fg(self.border_focused)
        } else {
            Style::default().fg(self.border_color)
        }
    }

    pub fn style_header(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.text).bg(self.header_bg)
        }
    }

    pub fn style_status(&self) -> Style {
        self.style_muted()
    }

    pub fn style_avatar(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::default()
                .fg(self.accent_fg)
                .bg(self.accent)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub fn style_day_pill(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.muted).bg(self.surface)
        }
    }

    pub fn style_favorite(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.favorite)
        }
    }

    // Compatibility aliases used by older call sites during the rewrite.
    pub fn style_outgoing_bubble_legacy_alias(&self) -> Style {
        self.style_outgoing_bubble()
    }
}

#[derive(Debug, Clone)]
pub struct ThemeLoadResult {
    pub theme: Theme,
    pub warning: Option<String>,
}

/// Current layout zoom percent (75 / 100 / 125 / 150).
pub fn ui_scale() -> u8 {
    tm_client::clamp_ui_scale(UI_SCALE.load(Ordering::Relaxed))
}

/// Install a zoom percent (snapped to supported steps). Returns the applied value.
pub fn set_ui_scale(pct: u8) -> u8 {
    let next = tm_client::clamp_ui_scale(pct);
    UI_SCALE.store(next, Ordering::Relaxed);
    next
}

pub fn zoom_in() -> u8 {
    set_ui_scale(tm_client::zoom_in_scale(ui_scale()))
}

pub fn zoom_out() -> u8 {
    set_ui_scale(tm_client::zoom_out_scale(ui_scale()))
}

/// Resolve and load the active theme.
pub fn load_theme(preferred: Option<&str>) -> ThemeLoadResult {
    let no_color = std::env::var("NO_COLOR").is_ok();
    let colorterm = std::env::var("COLORTERM").unwrap_or_default();
    let truecolor = !no_color && (colorterm.contains("truecolor") || colorterm.contains("24bit"));

    let name_from_env = std::env::var("TM_THEME").ok().filter(|s| !s.is_empty());
    let name = preferred
        .map(str::to_string)
        .or(name_from_env)
        .unwrap_or_else(|| "telegram-dark".into());

    let (file, path, warning) = resolve_theme_file(&name);
    let mut theme = theme_from_file(file, path, no_color, truecolor);
    if no_color {
        theme = strip_colors(theme);
    }
    ThemeLoadResult { theme, warning }
}

fn resolve_theme_file(name: &str) -> (ThemeFile, Option<PathBuf>, Option<String>) {
    // 1) Explicit ~/.config/tm/theme.yaml always wins when present and name is default-ish.
    if let Some(path) = config_theme_yaml() {
        if path.is_file() {
            match read_theme_file(&path) {
                Ok(file) => return (file, Some(path), None),
                Err(e) => {
                    return (
                        builtin(name),
                        None,
                        Some(format!("invalid {}: {e}; using built-in", path.display())),
                    );
                }
            }
        }
    }

    // 2) Named file under themes/
    if let Some(dir) = config_themes_dir() {
        let path = dir.join(format!("{name}.yaml"));
        if path.is_file() {
            match read_theme_file(&path) {
                Ok(file) => return (file, Some(path), None),
                Err(e) => {
                    return (
                        builtin(name),
                        None,
                        Some(format!("invalid {}: {e}; using built-in", path.display())),
                    );
                }
            }
        }
    }

    // 3) Built-ins
    if matches!(name, "telegram-dark" | "telegram-light" | "high-contrast") {
        return (builtin(name), None, None);
    }

    (
        telegram_dark_file(),
        None,
        Some(format!("unknown theme '{name}'; using telegram-dark")),
    )
}

fn builtin(name: &str) -> ThemeFile {
    match name {
        "telegram-light" => telegram_light_file(),
        "high-contrast" => high_contrast_file(),
        _ => telegram_dark_file(),
    }
}

fn read_theme_file(path: &Path) -> Result<ThemeFile, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_yaml::from_str(&raw).map_err(|e| e.to_string())
}

fn config_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("TM_CONFIG_DIR") {
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    dirs::config_dir().map(|d| d.join("tm"))
}

fn config_theme_yaml() -> Option<PathBuf> {
    config_dir().map(|d| d.join("theme.yaml"))
}

fn config_themes_dir() -> Option<PathBuf> {
    config_dir().map(|d| d.join("themes"))
}

pub fn active_theme_info() -> (String, Option<PathBuf>) {
    let t = Theme::current();
    (t.name.clone(), t.path.clone())
}

fn theme_from_file(
    file: ThemeFile,
    path: Option<PathBuf>,
    no_color: bool,
    truecolor: bool,
) -> Theme {
    let parse = |s: &str, fallback: Color| parse_color(s, truecolor).unwrap_or(fallback);
    Theme {
        name: file.name,
        path,
        no_color,
        truecolor,
        border: file.border,
        density: file.density,
        bubble_max_width_pct: file.bubble_max_width_pct.clamp(40, 95),
        list_width_pct: file.list_width_pct.clamp(20, 50),
        reduced_motion: file.reduced_motion || std::env::var("TM_REDUCED_MOTION").is_ok(),
        bg: parse(&file.colors.bg, Color::Black),
        surface: parse(&file.colors.surface, Color::DarkGray),
        text: parse(&file.colors.text, Color::White),
        muted: parse(&file.colors.muted, Color::Gray),
        accent: parse(&file.colors.accent, Color::Cyan),
        accent_fg: parse(&file.colors.accent_fg, Color::White),
        outgoing_bubble: parse(&file.colors.outgoing_bubble, Color::Blue),
        outgoing_fg: parse(&file.colors.outgoing_fg, Color::White),
        incoming_bubble: parse(&file.colors.incoming_bubble, Color::DarkGray),
        incoming_fg: parse(&file.colors.incoming_fg, Color::White),
        unread_badge: parse(&file.colors.unread_badge, Color::Cyan),
        unread_fg: parse(&file.colors.unread_fg, Color::White),
        border_color: parse(&file.colors.border, Color::DarkGray),
        border_focused: parse(&file.colors.border_focused, Color::Cyan),
        ok: parse(&file.colors.ok, Color::Green),
        warn: parse(&file.colors.warn, Color::Yellow),
        err: parse(&file.colors.err, Color::Red),
        header_bg: parse(&file.colors.header_bg, Color::Black),
        ai_strip_bg: parse(&file.colors.ai_strip_bg, Color::DarkGray),
        ai_chip_bg: parse(&file.colors.ai_chip_bg, Color::Blue),
        favorite: parse(&file.colors.favorite, Color::Yellow),
    }
}

fn strip_colors(mut t: Theme) -> Theme {
    t.no_color = true;
    t.bg = Color::Reset;
    t.surface = Color::Reset;
    t.text = Color::Reset;
    t.muted = Color::Reset;
    t.accent = Color::Reset;
    t.accent_fg = Color::Reset;
    t.outgoing_bubble = Color::Reset;
    t.outgoing_fg = Color::Reset;
    t.incoming_bubble = Color::Reset;
    t.incoming_fg = Color::Reset;
    t.unread_badge = Color::Reset;
    t.unread_fg = Color::Reset;
    t.border_color = Color::Reset;
    t.border_focused = Color::Reset;
    t.ok = Color::Reset;
    t.warn = Color::Reset;
    t.err = Color::Reset;
    t.header_bg = Color::Reset;
    t.ai_strip_bg = Color::Reset;
    t.ai_chip_bg = Color::Reset;
    t.favorite = Color::Reset;
    t
}

fn parse_color(s: &str, truecolor: bool) -> Option<Color> {
    let s = s.trim();
    if let Some(rgb) = s.strip_prefix('#') {
        if rgb.len() == 6 {
            let r = u8::from_str_radix(&rgb[0..2], 16).ok()?;
            let g = u8::from_str_radix(&rgb[2..4], 16).ok()?;
            let b = u8::from_str_radix(&rgb[4..6], 16).ok()?;
            return Some(if truecolor {
                Color::Rgb(r, g, b)
            } else {
                nearest_ansi(r, g, b)
            });
        }
    }
    match s.to_ascii_lowercase().as_str() {
        "black" => Some(Color::Black),
        "red" => Some(Color::Red),
        "green" => Some(Color::Green),
        "yellow" => Some(Color::Yellow),
        "blue" => Some(Color::Blue),
        "magenta" => Some(Color::Magenta),
        "cyan" => Some(Color::Cyan),
        "gray" | "grey" => Some(Color::Gray),
        "darkgray" | "darkgrey" => Some(Color::DarkGray),
        "white" => Some(Color::White),
        "reset" => Some(Color::Reset),
        _ => None,
    }
}

fn nearest_ansi(r: u8, g: u8, b: u8) -> Color {
    let colors = [
        (Color::Black, 0u8, 0u8, 0u8),
        (Color::Red, 205, 0, 0),
        (Color::Green, 0, 205, 0),
        (Color::Yellow, 205, 205, 0),
        (Color::Blue, 0, 0, 238),
        (Color::Magenta, 205, 0, 205),
        (Color::Cyan, 0, 205, 205),
        (Color::Gray, 229, 229, 229),
        (Color::DarkGray, 127, 127, 127),
        (Color::White, 255, 255, 255),
    ];
    colors
        .into_iter()
        .min_by_key(|(_, cr, cg, cb)| {
            let dr = i32::from(r) - i32::from(*cr);
            let dg = i32::from(g) - i32::from(*cg);
            let db = i32::from(b) - i32::from(*cb);
            dr * dr + dg * dg + db * db
        })
        .map(|(c, _, _, _)| c)
        .unwrap_or(Color::White)
}

fn telegram_dark_file() -> ThemeFile {
    ThemeFile {
        name: "telegram-dark".into(),
        colors: ThemeColors {
            bg: "#17212B".into(),
            surface: "#232E3C".into(),
            text: "#F5F5F5".into(),
            muted: "#7D8B99".into(),
            accent: "#2AABEE".into(),
            accent_fg: "#FFFFFF".into(),
            outgoing_bubble: "#2B5278".into(),
            outgoing_fg: "#F5F5F5".into(),
            // Slightly lifted vs bg so incoming bubbles read as surfaces.
            incoming_bubble: "#242F3D".into(),
            incoming_fg: "#F5F5F5".into(),
            unread_badge: "#2AABEE".into(),
            unread_fg: "#FFFFFF".into(),
            border: "#0E1621".into(),
            border_focused: "#2AABEE".into(),
            ok: "#4FAE4E".into(),
            warn: "#E5A219".into(),
            err: "#E53935".into(),
            header_bg: "#17212B".into(),
            ai_strip_bg: "#1C2733".into(),
            ai_chip_bg: "#2B5278".into(),
            favorite: "#E5A219".into(),
        },
        border: BorderStyleKind::Rounded,
        density: Density::Comfortable,
        bubble_max_width_pct: 72,
        list_width_pct: 34,
        reduced_motion: false,
    }
}

fn telegram_light_file() -> ThemeFile {
    ThemeFile {
        name: "telegram-light".into(),
        colors: ThemeColors {
            bg: "#FFFFFF".into(),
            surface: "#F1F3F4".into(),
            text: "#000000".into(),
            muted: "#707579".into(),
            accent: "#2AABEE".into(),
            accent_fg: "#FFFFFF".into(),
            outgoing_bubble: "#EFFDDE".into(),
            outgoing_fg: "#000000".into(),
            incoming_bubble: "#F1F3F4".into(),
            incoming_fg: "#000000".into(),
            unread_badge: "#2AABEE".into(),
            unread_fg: "#FFFFFF".into(),
            border: "#DCE1E6".into(),
            border_focused: "#2AABEE".into(),
            ok: "#4FAE4E".into(),
            warn: "#E5A219".into(),
            err: "#E53935".into(),
            header_bg: "#FFFFFF".into(),
            ai_strip_bg: "#E8EEF4".into(),
            ai_chip_bg: "#D6E9F8".into(),
            favorite: "#C47F00".into(),
        },
        border: BorderStyleKind::Rounded,
        density: Density::Comfortable,
        bubble_max_width_pct: 72,
        list_width_pct: 34,
        reduced_motion: false,
    }
}

fn high_contrast_file() -> ThemeFile {
    ThemeFile {
        name: "high-contrast".into(),
        colors: ThemeColors {
            bg: "#000000".into(),
            surface: "#1A1A1A".into(),
            text: "#FFFFFF".into(),
            muted: "#C0C0C0".into(),
            accent: "#00FFFF".into(),
            accent_fg: "#000000".into(),
            outgoing_bubble: "#0044AA".into(),
            outgoing_fg: "#FFFFFF".into(),
            incoming_bubble: "#222222".into(),
            incoming_fg: "#FFFFFF".into(),
            unread_badge: "#FFFF00".into(),
            unread_fg: "#000000".into(),
            border: "#FFFFFF".into(),
            border_focused: "#00FFFF".into(),
            ok: "#00FF00".into(),
            warn: "#FFFF00".into(),
            err: "#FF0000".into(),
            header_bg: "#000000".into(),
            ai_strip_bg: "#111111".into(),
            ai_chip_bg: "#0044AA".into(),
            favorite: "#FFFF00".into(),
        },
        border: BorderStyleKind::Plain,
        density: Density::Compact,
        bubble_max_width_pct: 80,
        list_width_pct: 36,
        reduced_motion: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_builtin() {
        let saved_nc = std::env::var("NO_COLOR").ok();
        let saved_ct = std::env::var("COLORTERM").ok();
        std::env::remove_var("NO_COLOR");
        std::env::set_var("COLORTERM", "truecolor");
        let r = load_theme(Some("telegram-dark"));
        match saved_nc {
            Some(v) => std::env::set_var("NO_COLOR", v),
            None => std::env::remove_var("NO_COLOR"),
        }
        match saved_ct {
            Some(v) => std::env::set_var("COLORTERM", v),
            None => std::env::remove_var("COLORTERM"),
        }
        assert_eq!(r.theme.name, "telegram-dark");
        assert!(r.warning.is_none());
        assert_eq!(r.theme.accent, Color::Rgb(42, 171, 238));
        assert_eq!(r.theme.bubble_max_width_pct, 72);
    }

    #[test]
    fn unknown_falls_back() {
        let r = load_theme(Some("does-not-exist-xyz"));
        assert_eq!(r.theme.name, "telegram-dark");
        assert!(r.warning.is_some());
    }

    #[test]
    fn yaml_roundtrip_shape() {
        let yaml = serde_yaml::to_string(&telegram_dark_file()).unwrap();
        let parsed: ThemeFile = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(parsed.name, "telegram-dark");
        assert_eq!(parsed.bubble_max_width_pct, 72);
    }

    #[test]
    fn invalid_yaml_file_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("theme.yaml");
        std::fs::write(&path, "colors: [\n").unwrap();
        std::env::set_var("TM_CONFIG_DIR", dir.path());
        let r = load_theme(Some("telegram-dark"));
        std::env::remove_var("TM_CONFIG_DIR");
        assert!(r.warning.is_some());
        assert_eq!(r.theme.name, "telegram-dark");
    }
}
