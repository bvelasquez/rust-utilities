//! Dark Messages chrome. Tokens follow the TUI telegram-dark palette.

use egui::{Color32, CornerRadius, Stroke};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub bg: Color32,
    pub surface: Color32,
    pub header: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_fg: Color32,
    pub outgoing: Color32,
    pub outgoing_fg: Color32,
    pub incoming: Color32,
    pub selected: Color32,
    pub hover: Color32,
    pub unread: Color32,
    pub unread_fg: Color32,
    pub border: Color32,
    pub hairline: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub err: Color32,
    pub ai_bg: Color32,
    pub ai_chip: Color32,
    pub favorite: Color32,
    pub composer_bg: Color32,
    pub focus_ring: Color32,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            bg: rgb(0x14, 0x1C, 0x24),
            surface: rgb(0x1E, 0x28, 0x34),
            header: rgb(0x12, 0x18, 0x20),
            text: rgb(0xEE, 0xF2, 0xF6),
            muted: rgb(0x8A, 0x98, 0xA6),
            accent: rgb(0x2A, 0xAB, 0xEE),
            accent_fg: rgb(0xFF, 0xFF, 0xFF),
            outgoing: rgb(0x2A, 0x4F, 0x72),
            outgoing_fg: rgb(0xF3, 0xF7, 0xFB),
            incoming: rgb(0x22, 0x2C, 0x38),
            selected: rgb(0x24, 0x3A, 0x52),
            hover: rgb(0x1A, 0x26, 0x32),
            unread: rgb(0x2A, 0xAB, 0xEE),
            unread_fg: rgb(0xFF, 0xFF, 0xFF),
            border: rgb(0x0B, 0x11, 0x18),
            hairline: rgb(0x2A, 0x36, 0x44),
            ok: rgb(0x4F, 0xAE, 0x4E),
            warn: rgb(0xE5, 0xA2, 0x19),
            err: rgb(0xE5, 0x39, 0x35),
            ai_bg: rgb(0x18, 0x22, 0x2C),
            ai_chip: rgb(0x2A, 0x4F, 0x72),
            favorite: rgb(0xE5, 0xA2, 0x19),
            composer_bg: rgb(0x1A, 0x24, 0x30),
            focus_ring: rgb(0x2A, 0xAB, 0xEE),
        }
    }

    pub fn avatar_fill(self, seed: &str) -> Color32 {
        const PALETTE: [Color32; 8] = [
            Color32::from_rgb(0x2A, 0xAB, 0xEE),
            Color32::from_rgb(0x6B, 0xC4, 0x9A),
            Color32::from_rgb(0xE5, 0xA2, 0x19),
            Color32::from_rgb(0xC4, 0x7A, 0xC0),
            Color32::from_rgb(0xE0, 0x6C, 0x75),
            Color32::from_rgb(0x56, 0xB6, 0xC2),
            Color32::from_rgb(0xD1, 0x9A, 0x66),
            Color32::from_rgb(0x61, 0xAF, 0xEF),
        ];
        let mut h: u32 = 0;
        for b in seed.as_bytes() {
            h = h.wrapping_mul(31).wrapping_add(u32::from(*b));
        }
        PALETTE[(h as usize) % PALETTE.len()]
    }
}

fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Install dark visuals once per context.
pub fn install(ctx: &egui::Context) {
    let t = Theme::dark();
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = t.bg;
    visuals.window_fill = t.surface;
    visuals.extreme_bg_color = t.header;
    visuals.faint_bg_color = t.surface;
    visuals.widgets.noninteractive.bg_fill = t.bg;
    visuals.widgets.noninteractive.fg_stroke.color = t.text;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, t.hairline);
    visuals.widgets.inactive.bg_fill = t.surface;
    visuals.widgets.inactive.weak_bg_fill = t.surface;
    visuals.widgets.inactive.fg_stroke.color = t.text;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, t.hairline);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
    visuals.widgets.inactive.expansion = 0.0;
    visuals.widgets.hovered.bg_fill = t.hover;
    visuals.widgets.hovered.weak_bg_fill = t.hover;
    visuals.widgets.hovered.fg_stroke.color = t.text;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, t.accent);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
    visuals.widgets.active.bg_fill = t.selected;
    visuals.widgets.active.weak_bg_fill = t.selected;
    visuals.widgets.active.fg_stroke.color = t.text;
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    visuals.widgets.open.bg_fill = t.surface;
    visuals.widgets.open.corner_radius = CornerRadius::same(8);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(0x2A, 0xAB, 0xEE, 48);
    visuals.selection.stroke.color = t.accent;
    visuals.hyperlink_color = t.accent;
    visuals.override_text_color = Some(t.text);
    visuals.window_stroke = Stroke::new(1.0_f32, t.border);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.window_shadow = egui::Shadow {
        offset: [0, 8],
        blur: 28,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.popup_shadow = egui::Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(100),
    };
    // macOS reports the window appearance as a *system* theme (`egui-winit` feeds it
    // into `RawInput::system_theme`), and egui's default `ThemePreference::System`
    // picks its own default style from it — the light one under Light Appearance.
    // That style is dark text on light fills, so it lands as dark-on-dark here:
    // `TextEdit` colors its text from `visuals.override_text_color`, else from
    // `widgets.inactive.text_color()`, so an unset light style makes the composer
    // unreadable. This palette has no light variant, so pin the preference and write
    // it into *both* theme entries; a system appearance change then cannot deselect it.
    ctx.set_theme(egui::ThemePreference::Dark);
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        ctx.set_visuals_of(theme, visuals.clone());
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(12.0, 6.0);
            style.spacing.window_margin = egui::Margin::same(16);
            style.spacing.interact_size.y = 28.0;
            style.interaction.tooltip_delay = 0.35;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_accent_is_telegram_blue() {
        let theme = Theme::dark();
        assert_eq!(theme.accent, Color32::from_rgb(0x2A, 0xAB, 0xEE));
        assert!(theme.bg.r() < theme.text.r());
        assert_eq!(theme.favorite, theme.warn);
        assert_ne!(theme.outgoing, theme.bg);
        assert_ne!(theme.avatar_fill("Alex"), theme.avatar_fill("Sam"));
    }

    /// macOS Light Appearance: cover the composer's real paint path — egui resolves
    /// `ThemePreference::System` against the OS-reported theme on each pass, so the
    /// resolved style must stay the dark palette and the composer's own text color
    /// must stay legible on the composer fill.
    #[test]
    fn light_system_appearance_keeps_composer_text_readable() {
        let ctx = egui::Context::default();
        install(&ctx);

        let mut composer_text = String::from("hello");
        let mut observed = None;
        ctx.run(
            egui::RawInput {
                system_theme: Some(egui::Theme::Light),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let output = egui::TextEdit::multiline(&mut composer_text)
                        .frame(false)
                        .desired_rows(2)
                        .show(ui);
                    observed = Some((
                        ctx.theme(),
                        ui.visuals().override_text_color,
                        output.galley.job.sections[0].format.color,
                    ));
                });
            },
        );

        let theme = Theme::dark();
        let (resolved, override_color, text_color) = observed.expect("one pass");
        assert_eq!(
            resolved,
            egui::Theme::Dark,
            "system Light must not deselect the dark palette"
        );
        assert_eq!(override_color, Some(theme.text));
        assert_eq!(text_color, theme.text);
        assert!(
            contrast_ratio(text_color, theme.composer_bg) > 4.5,
            "composer text {text_color:?} on composer fill {:?} is unreadable",
            theme.composer_bg
        );
    }

    fn contrast_ratio(a: Color32, b: Color32) -> f32 {
        let (hi, lo) = {
            let (a, b) = (relative_luminance(a), relative_luminance(b));
            if a > b {
                (a, b)
            } else {
                (b, a)
            }
        };
        (hi + 0.05) / (lo + 0.05)
    }

    fn relative_luminance(c: Color32) -> f32 {
        fn channel(v: u8) -> f32 {
            let v = v as f32 / 255.0;
            if v <= 0.039_28 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }
}
