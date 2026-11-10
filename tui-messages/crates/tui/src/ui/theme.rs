//! Terminal color palette with `NO_COLOR` and 16-color fallbacks.

use std::sync::OnceLock;

use ratatui::style::{Color, Modifier, Style};

static THEME: OnceLock<Theme> = OnceLock::new();

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub no_color: bool,
    pub truecolor: bool,
    pub accent: Color,
    pub accent_fg_on_accent: Color,
    pub surface: Color,
    pub bg: Color,
    pub muted: Color,
    pub text: Color,
    pub incoming_bg: Color,
    pub ok: Color,
    pub warn: Color,
    pub err: Color,
}

impl Theme {
    /// Detect terminal capabilities once per process.
    pub fn detect() -> &'static Theme {
        THEME.get_or_init(Self::build)
    }

    fn build() -> Theme {
        let no_color = std::env::var("NO_COLOR").is_ok();
        let colorterm = std::env::var("COLORTERM").unwrap_or_default();
        let truecolor =
            !no_color && (colorterm.contains("truecolor") || colorterm.contains("24bit"));

        if no_color {
            return Theme {
                no_color: true,
                truecolor: false,
                accent: Color::Reset,
                accent_fg_on_accent: Color::Reset,
                surface: Color::Reset,
                bg: Color::Reset,
                muted: Color::Reset,
                text: Color::Reset,
                incoming_bg: Color::Reset,
                ok: Color::Reset,
                warn: Color::Reset,
                err: Color::Reset,
            };
        }

        if truecolor {
            Theme {
                no_color: false,
                truecolor: true,
                accent: Color::Rgb(0, 122, 255),
                accent_fg_on_accent: Color::Rgb(255, 255, 255),
                surface: Color::Rgb(28, 28, 30),
                bg: Color::Rgb(18, 18, 20),
                muted: Color::Rgb(142, 142, 147),
                text: Color::Rgb(229, 229, 234),
                incoming_bg: Color::Rgb(44, 44, 46),
                ok: Color::Rgb(52, 199, 89),
                warn: Color::Rgb(255, 204, 0),
                err: Color::Rgb(255, 59, 48),
            }
        } else {
            Theme {
                no_color: false,
                truecolor: false,
                accent: Color::Blue,
                accent_fg_on_accent: Color::White,
                surface: Color::DarkGray,
                bg: Color::Black,
                muted: Color::Gray,
                text: Color::White,
                incoming_bg: Color::DarkGray,
                ok: Color::Green,
                warn: Color::Yellow,
                err: Color::Red,
            }
        }
    }

    pub fn style_accent(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.accent)
        }
    }

    pub fn style_muted(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.muted)
        }
    }

    pub fn style_text(&self) -> Style {
        if self.no_color {
            Style::default()
        } else {
            Style::default().fg(self.text)
        }
    }

    pub fn style_outgoing_bubble(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default()
                .fg(self.accent_fg_on_accent)
                .bg(self.accent)
        }
    }

    pub fn style_incoming_bubble(&self) -> Style {
        if self.no_color {
            Style::default()
        } else {
            Style::default().fg(self.text).bg(self.incoming_bg)
        }
    }

    pub fn style_selected(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default()
                .bg(self.surface)
                .fg(self.text)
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
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.muted)
        }
    }
}
