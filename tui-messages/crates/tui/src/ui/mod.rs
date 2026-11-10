//! Ratatui widgets and layout. Owned by the TUI-widgets agent.
//!
//! FROZEN INTERFACE (parent): `app`/`state` call only the items below; `ui`
//! consumes only `crate::viewmodel`. Do not change these signatures.

mod chat_list;
mod composer;
pub mod demo;
mod glyphs;
mod layout;
mod overlays;
mod status_bar;
mod theme;
mod thread;
mod thread_layout;
mod time;
mod wrap;

#[cfg(test)]
mod tests;

use chrono::Local;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::viewmodel::ViewModel;

pub use theme::Theme;
pub use time::{format_clock, format_day_separator, format_relative, ClockFormat};

/// Draw one full frame from the view model (chat list, thread, composer,
/// status bar, overlays). Must be a pure function of `vm` and the frame area.
pub fn draw(frame: &mut Frame, vm: &ViewModel) {
    let area = frame.area();
    let theme = theme::Theme::detect();
    let offset_secs = Local::now().offset().local_minus_utc();

    let composer_h = if vm.thread.is_some() && area.width >= layout::MIN_COLS {
        composer_rows(vm, composer_area_width(area, vm.focus))
    } else {
        0
    };

    let ui_layout = layout::compute_layout(area, vm.focus, composer_h);

    if ui_layout.too_small {
        draw_too_small(frame, area, theme);
        return;
    }

    if let Some(list) = ui_layout.list {
        chat_list::draw_chat_list(frame, vm, list, &ui_layout, theme, offset_secs);
    }

    if let Some(thread_area) = ui_layout.thread {
        if let Some(ref thread) = vm.thread {
            thread::draw_thread(
                frame,
                vm,
                thread,
                thread_area,
                &ui_layout,
                theme,
                offset_secs,
            );
        } else {
            draw_empty_thread(frame, thread_area, vm, theme);
        }
    }

    if let Some(comp) = ui_layout.composer {
        let set_cursor = vm.overlay.is_none();
        composer::draw_composer(frame, vm, comp, theme, set_cursor);
    }

    status_bar::draw_status_bar(frame, vm, ui_layout.status, theme);

    if vm.overlay.is_some() {
        overlays::draw_overlays(frame, vm, area, theme);
    }
}

/// Geometry of the thread pane for scroll handling. `app` calls this each
/// frame with the full terminal `area` to clamp `scroll_from_bottom` and to
/// decide when to load older history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThreadMetrics {
    /// Total wrapped lines of all thread items at the current width.
    pub total_lines: usize,
    /// Lines visible in the thread viewport.
    pub viewport_lines: usize,
    /// Largest meaningful `scroll_from_bottom` (`total_lines - viewport_lines`, min 0).
    pub max_scroll: usize,
}

/// Compute [`ThreadMetrics`] for `vm.thread` when the whole UI is drawn in `area`.
/// Returns the default (zeros) when no thread is open.
pub fn thread_metrics(vm: &ViewModel, area: Rect) -> ThreadMetrics {
    let Some(ref thread) = vm.thread else {
        return ThreadMetrics::default();
    };
    if area.width < layout::MIN_COLS || area.height < layout::MIN_ROWS {
        return ThreadMetrics::default();
    }

    let composer_h = composer_rows(vm, composer_area_width(area, vm.focus));
    let ui = layout::compute_layout(area, vm.focus, composer_h);

    let Some(thread_rect) = ui.thread else {
        return ThreadMetrics::default();
    };

    let inner_w = thread_rect.width.saturating_sub(2);
    let inner_h = thread_rect.height.saturating_sub(2).saturating_sub(1);
    let offset_secs = Local::now().offset().local_minus_utc();
    let ctx =
        thread_layout::ThreadLayoutCtx::new(thread, inner_w, vm.unicode, vm.now_ms, offset_secs);
    let total = ctx.total_line_count();
    let viewport = inner_h as usize;
    let max_scroll = total.saturating_sub(viewport);

    ThreadMetrics {
        total_lines: total,
        viewport_lines: viewport,
        max_scroll,
    }
}

/// Height in terminal rows the composer needs at this width (1..=6 plus
/// borders); `app` uses it to size mouse hit areas if needed. Optional helper.
pub fn composer_rows(vm: &ViewModel, width: u16) -> u16 {
    if width < 4 {
        return 3;
    }
    composer::composer_row_count(&vm.composer, width)
}

fn composer_area_width(area: Rect, _focus: crate::viewmodel::Focus) -> u16 {
    if area.width < layout::NARROW_BREAK {
        area.width
    } else {
        let list_w = layout::list_width(area.width);
        area.width.saturating_sub(list_w)
    }
}

fn draw_too_small(frame: &mut Frame, area: Rect, theme: &Theme) {
    let msg = "Too small";
    let w = msg.len() as u16;
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height / 2;
    let rect = Rect::new(x, y, w.min(area.width), 1.min(area.height));
    let para = Paragraph::new(Line::from(Span::styled(
        msg,
        theme.style_text().add_modifier(Modifier::BOLD),
    )));
    frame.render_widget(para, rect);
}

fn draw_empty_thread(frame: &mut Frame, area: Rect, vm: &ViewModel, theme: &Theme) {
    let focused = vm.focus == crate::viewmodel::Focus::Thread && vm.overlay.is_none();
    let border_style = if focused {
        theme.style_accent()
    } else {
        theme.style_dim_focus()
    };
    let block = ratatui::widgets::Block::default()
        .borders(ratatui::widgets::Borders::ALL)
        .border_style(border_style)
        .title(" Select a chat ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let p = Paragraph::new("Press Enter to open a conversation.").style(theme.style_muted());
    frame.render_widget(p, inner);
}
