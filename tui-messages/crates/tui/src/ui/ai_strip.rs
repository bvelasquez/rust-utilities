//! Sticky AI commentary strip above the composer.
//!
//! Summary is word-wrapped into a viewport; overflow scrolls (mouse wheel).
//! Reply chips sit under the summary and wrap onto a second row if needed.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::viewmodel::{AiStripView, ViewModel};

use super::paint::fill_rect;
use super::theme::Theme;
use super::wrap::wrap_lines;

/// Soft cap on summary viewport rows (chips + borders are extra).
const MAX_SUMMARY_VIEWPORT: usize = 10;
/// Prefer at least this many summary rows when content needs it.
const MIN_SUMMARY_VIEWPORT: usize = 2;
const MAX_CHIP_ROWS: usize = 2;

/// Rows occupied by the AI strip when visible.
pub fn ai_strip_row_count(strip: &AiStripView, width: u16) -> u16 {
    if width < 8 {
        return 0;
    }
    let inner_w = width.saturating_sub(2);
    let summary_rows = summary_viewport_rows(strip, inner_w);
    let chip_rows = chip_row_count(strip, inner_w);
    let pace_rows = usize::from(strip.pace_alert.as_ref().is_some_and(|s| !s.is_empty()));
    (2 + pace_rows + summary_rows + chip_rows) as u16
}

fn summary_text(strip: &AiStripView) -> String {
    let raw = if let Some(ref hint) = strip.setup_hint {
        hint.clone()
    } else if strip.loading && strip.summary.is_empty() {
        "Analyzing…".into()
    } else if let Some(ref err) = strip.error {
        err.clone()
    } else if !strip.summary.is_empty() {
        if strip.loading {
            format!("↻ {}", strip.summary)
        } else {
            strip.summary.clone()
        }
    } else {
        "Open a chat for commentary · a toggles · F facts · scroll wheel for more".into()
    };
    let body = raw
        .replace("\\n", "\n")
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    if let Some(pace) = strip.pace_alert.as_deref().filter(|s| !s.is_empty()) {
        if body.is_empty() {
            pace.to_string()
        } else {
            format!("{pace}\n\n{body}")
        }
    } else {
        body
    }
}

/// True when the strip is showing model commentary (not hint/error/placeholder).
fn is_commentary(strip: &AiStripView) -> bool {
    strip.setup_hint.is_none() && strip.error.is_none() && !strip.summary.is_empty()
}

/// Split commentary into discrete beats and prefix each with `* `.
fn format_summary_beats(raw: &str) -> Vec<String> {
    let mut beats = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Drop a leading refresh marker so bullets stay clean while reloading.
        let trimmed = trimmed.strip_prefix('↻').map(str::trim).unwrap_or(trimmed);
        let body = strip_leading_bullet(trimmed);
        if body.is_empty() {
            continue;
        }
        // One blob with several sentences → split so the strip stays scannable.
        if !body.contains('\n') && sentence_count(body) > 1 {
            for part in split_sentences(body) {
                if !part.is_empty() {
                    beats.push(part);
                }
            }
        } else {
            beats.push(body.to_string());
        }
    }
    if beats.is_empty() {
        return vec![];
    }
    beats.into_iter().map(|b| format!("* {b}")).collect()
}

fn strip_leading_bullet(s: &str) -> &str {
    let s = s.trim();
    for prefix in ["* ", "• ", "- ", "– ", "— "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return rest.trim();
        }
    }
    let mut chars = s.chars();
    if matches!(chars.next(), Some('*' | '•' | '-')) {
        let rest = chars.as_str().trim_start();
        if !rest.is_empty() {
            return rest;
        }
    }
    s
}

fn sentence_count(s: &str) -> usize {
    split_sentences(s).len()
}

fn split_sentences(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (i, c) in s.char_indices() {
        if !matches!(c, '.' | '!' | '?') {
            continue;
        }
        let after = i + c.len_utf8();
        let rest = &s[after..];
        let trimmed = rest.trim_start();
        let at_end = trimmed.is_empty();
        // Require whitespace after the stop, then a capital / digit (avoids "U.S.").
        let looks_new = rest.chars().next().is_some_and(|ch| ch.is_whitespace())
            && trimmed
                .chars()
                .next()
                .is_some_and(|ch| ch.is_uppercase() || ch.is_ascii_digit());
        if !(at_end || looks_new) {
            continue;
        }
        let piece = s[start..after].trim();
        if !piece.is_empty() {
            out.push(piece.to_string());
        }
        start = after + (rest.len() - trimmed.len());
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

fn wrapped_summary(strip: &AiStripView, inner_w: u16) -> Vec<String> {
    let raw = summary_text(strip);
    if !is_commentary(strip) {
        return wrap_lines(&raw, inner_w);
    }
    let beats = format_summary_beats(&raw);
    if beats.is_empty() {
        return wrap_lines(&raw, inner_w);
    }
    let mut out = Vec::new();
    for (bi, beat) in beats.iter().enumerate() {
        // "* " / "↻ * " on first line; hanging "  " on wrap continuations.
        let body = beat.strip_prefix("* ").unwrap_or(beat.as_str());
        let head = if bi == 0 && strip.loading {
            "↻ * "
        } else {
            "* "
        };
        let head_w = head.width() as u16;
        let hang = "  ";
        let hang_w = hang.width() as u16;
        // Wrap to the tighter budget so every painted line fits inner_w.
        let budget = inner_w.saturating_sub(head_w.max(hang_w)).max(1);
        let body_lines = wrap_lines(body, budget);
        for (li, line) in body_lines.into_iter().enumerate() {
            if li == 0 {
                out.push(format!("{head}{line}"));
            } else {
                out.push(format!("{hang}{line}"));
            }
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

fn summary_viewport_rows(strip: &AiStripView, inner_w: u16) -> usize {
    let total = wrapped_summary(strip, inner_w).len().max(1);
    total.clamp(MIN_SUMMARY_VIEWPORT, MAX_SUMMARY_VIEWPORT)
}

fn show_chips(strip: &AiStripView) -> bool {
    !strip.suggested_replies.is_empty() && strip.error.is_none() && strip.setup_hint.is_none()
}

fn chip_row_count(strip: &AiStripView, inner_w: u16) -> usize {
    if !show_chips(strip) {
        return 0;
    }
    layout_chip_rows(&strip.suggested_replies, inner_w)
        .len()
        .clamp(1, MAX_CHIP_ROWS)
}

/// Pack reply chips into 1–2 display rows.
fn layout_chip_rows(replies: &[String], width: u16) -> Vec<Vec<(usize, String)>> {
    let mut rows: Vec<Vec<(usize, String)>> = vec![Vec::new()];
    let mut used = 0u16;
    for (i, reply) in replies.iter().take(3).enumerate() {
        let label = format!("[{}] {}", i + 1, reply);
        let cell_w = (label.width() as u16).saturating_add(2); // padding spaces
        let gap = if rows.last().is_some_and(|r| !r.is_empty()) {
            1u16
        } else {
            0
        };
        if used + gap + cell_w > width && !rows.last().unwrap().is_empty() {
            if rows.len() >= MAX_CHIP_ROWS {
                break;
            }
            rows.push(Vec::new());
            used = 0;
        }
        if let Some(row) = rows.last_mut() {
            if !row.is_empty() {
                used = used.saturating_add(1);
            }
            row.push((i, label));
            used = used.saturating_add(cell_w);
        }
    }
    rows.retain(|r| !r.is_empty());
    if rows.is_empty() {
        rows.push(Vec::new());
    }
    rows
}

pub fn draw_ai_strip(
    frame: &mut Frame,
    vm: &ViewModel,
    strip: &AiStripView,
    area: Rect,
    theme: &Theme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    fill_rect(frame, area, Style::default().bg(theme.ai_strip_bg));

    let all_wrapped = wrapped_summary(strip, area.width.saturating_sub(2));
    let chip_rows_planned = if show_chips(strip) {
        chip_row_count(strip, area.width.saturating_sub(2))
    } else {
        0
    };
    let viewport_capacity = area
        .height
        .saturating_sub(2)
        .saturating_sub(chip_rows_planned as u16) as usize;
    let preview_max = all_wrapped.len().saturating_sub(viewport_capacity.max(1));
    let preview_scroll = strip.summary_scroll.min(preview_max);
    let more_above = preview_scroll > 0;
    let more_below = preview_scroll + viewport_capacity.max(1) < all_wrapped.len();

    let mut title = if strip.mode_label.is_empty() {
        String::from(" AI ")
    } else {
        format!(" AI · {} ", strip.mode_label)
    };
    if more_above || more_below {
        title.push_str("· scroll ");
        if more_above {
            title.push('↑');
        }
        if more_below {
            title.push('↓');
        }
        title.push(' ');
    }

    let block = Block::default()
        .borders(theme.block_borders())
        .border_type(theme.border_type())
        .border_style(theme.style_border(false))
        .style(Style::default().bg(theme.ai_strip_bg))
        .title(Span::styled(
            title,
            theme.style_muted().bg(theme.ai_strip_bg),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let chips = show_chips(strip);
    let chip_layout = if chips {
        layout_chip_rows(&strip.suggested_replies, inner.width)
    } else {
        Vec::new()
    };
    let chip_h = chip_layout.len().min(MAX_CHIP_ROWS);
    let summary_h = inner.height.saturating_sub(chip_h as u16).max(1) as usize;

    let max_scroll = all_wrapped.len().saturating_sub(summary_h);
    let scroll = strip.summary_scroll.min(max_scroll);
    let end = (scroll + summary_h).min(all_wrapped.len());
    let visible = if all_wrapped.is_empty() {
        Vec::new()
    } else {
        all_wrapped[scroll..end].to_vec()
    };

    let style = if strip.setup_hint.is_some() {
        theme.style_warn().bg(theme.ai_strip_bg)
    } else if strip.error.is_some() {
        theme.style_err().bg(theme.ai_strip_bg)
    } else if strip.summary.is_empty() {
        theme.style_muted().bg(theme.ai_strip_bg)
    } else {
        theme.style_text().bg(theme.ai_strip_bg)
    };

    let mut lines: Vec<Line> = visible
        .into_iter()
        .map(|l| Line::from(Span::styled(l, style)))
        .collect();

    // Pad summary region so chips stay pinned to the bottom of the strip.
    while lines.len() < summary_h {
        lines.push(Line::from(Span::styled(
            "",
            Style::default().bg(theme.ai_strip_bg),
        )));
    }
    lines.truncate(summary_h);

    for row in chip_layout.iter().take(MAX_CHIP_ROWS) {
        lines.push(render_chip_row(row, theme));
    }

    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.ai_strip_bg)),
        inner,
    );

    let _ = vm;
}

fn render_chip_row(row: &[(usize, String)], theme: &Theme) -> Line<'static> {
    let mut spans = Vec::new();
    for (i, (_idx, label)) in row.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(
            format!(" {label} "),
            Style::default()
                .fg(theme.text)
                .bg(theme.ai_chip_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    Line::from(spans)
}

/// Hit-test chip index. Chips occupy the bottom `chip_rows` of the strip inner area.
pub fn chip_at(strip: &AiStripView, strip_area: Rect, column: u16, row: u16) -> Option<usize> {
    if !show_chips(strip) || strip_area.height < 3 {
        return None;
    }
    let inner_w = strip_area.width.saturating_sub(2);
    let chip_rows = layout_chip_rows(&strip.suggested_replies, inner_w);
    let chip_h = chip_rows.len() as u16;
    let first_chip_y = strip_area
        .y
        .saturating_add(strip_area.height.saturating_sub(1 + chip_h));
    if row < first_chip_y
        || row
            >= strip_area
                .y
                .saturating_add(strip_area.height.saturating_sub(1))
    {
        return None;
    }
    let row_i = (row - first_chip_y) as usize;
    let chips = chip_rows.get(row_i)?;

    let inner_x = strip_area.x.saturating_add(1);
    if column < inner_x {
        return None;
    }
    let mut x = inner_x;
    for (i, (idx, label)) in chips.iter().enumerate() {
        if i > 0 {
            x = x.saturating_add(1);
        }
        let w = (label.width() as u16).saturating_add(2);
        if column >= x && column < x + w {
            return Some(*idx);
        }
        x = x.saturating_add(w);
    }
    None
}

/// Max summary scroll offset for the strip at `width` with the height it would claim.
pub fn max_summary_scroll(strip: &AiStripView, width: u16) -> usize {
    let inner_w = width.saturating_sub(2);
    let total = wrapped_summary(strip, inner_w).len();
    let viewport = summary_viewport_rows(strip, inner_w);
    total.saturating_sub(viewport)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_grows_with_wrapped_summary() {
        let strip = AiStripView {
            summary: "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi.".into(),
            suggested_replies: vec!["Ok".into(), "Sounds good".into()],
            ..Default::default()
        };
        let short = ai_strip_row_count(&strip, 40);
        let wide = ai_strip_row_count(&strip, 120);
        assert!(short >= 5, "expected multi-line strip, got {short}");
        assert!(wide >= 4);
        assert!(short >= wide);
    }

    #[test]
    fn wrap_preserves_words_across_lines() {
        let strip = AiStripView {
            summary: "The wifi extender is working after reboot.".into(),
            ..Default::default()
        };
        let lines = wrapped_summary(&strip, 20);
        let joined = lines.join(" ");
        assert!(joined.contains("wifi"));
        assert!(joined.contains("extender"));
        assert!(lines.iter().all(|l| l.width() <= 20));
    }

    #[test]
    fn summary_beats_get_asterisks() {
        let strip = AiStripView {
            summary: "Wifi is back after reboot.\nThey asked about dinner tonight.".into(),
            ..Default::default()
        };
        let lines = wrapped_summary(&strip, 80);
        let starred = lines
            .iter()
            .filter(|l| l.trim_start().starts_with("* "))
            .count();
        assert!(starred >= 2, "expected bullet lines, got {lines:?}");
        assert!(lines.iter().any(|l| l.contains("Wifi is back")));
        assert!(lines.iter().any(|l| l.contains("dinner tonight")));
    }

    #[test]
    fn glued_sentences_become_separate_beats() {
        let strip = AiStripView {
            summary:
                "Extender reboot fixed the dropouts. Open question is whether to keep the old AP."
                    .into(),
            ..Default::default()
        };
        let lines = wrapped_summary(&strip, 100);
        let starred = lines.iter().filter(|l| l.starts_with("* ")).count();
        assert_eq!(starred, 2, "got {lines:?}");
    }

    #[test]
    fn chips_wrap_to_second_row() {
        let rows = layout_chip_rows(
            &[
                "Sure, that works for me".into(),
                "Can you send the address?".into(),
                "Let's talk tomorrow".into(),
            ],
            36,
        );
        assert!(rows.len() >= 2, "expected chips on 2 rows, got {rows:?}");
    }

    #[test]
    fn pin_to_end_exposes_latest_beat() {
        let mut strip = AiStripView {
            summary: (1..=12)
                .map(|n| format!("Beat number {n} with enough words to wrap a little."))
                .collect::<Vec<_>>()
                .join("\n"),
            summary_scroll: usize::MAX,
            ..Default::default()
        };
        let lines = wrapped_summary(&strip, 40);
        assert!(lines.len() > MAX_SUMMARY_VIEWPORT);
        let max = max_summary_scroll(&strip, 42);
        assert!(max > 0);
        // Effective scroll used by draw clamps MAX → max.
        strip.summary_scroll = strip.summary_scroll.min(max);
        assert_eq!(strip.summary_scroll, max);
        let start = strip.summary_scroll;
        let visible = &lines[start..];
        let joined = visible.join(" ");
        assert!(
            joined.contains("Beat number 12"),
            "expected latest beat visible, got {joined}"
        );
        assert!(
            !joined.contains("Beat number 1 "),
            "oldest beat should be scrolled off"
        );
    }
}
