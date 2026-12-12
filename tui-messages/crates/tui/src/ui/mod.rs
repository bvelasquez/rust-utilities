//! Ratatui widgets and layout. Owned by the TUI-widgets agent.
//!
//! FROZEN INTERFACE (parent): `app`/`state` call only the items below; `ui`
//! consumes only `crate::viewmodel`. Do not change these signatures.

mod ai_strip;
mod chat_list;
mod composer;
pub mod demo;
mod effects;
mod glyphs;
mod hit;
mod layout;
mod operate_banner;
mod overlays;
mod paint;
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

pub use ai_strip::max_summary_scroll as ai_strip_max_scroll;
pub use hit::{hit_test, sel_from_bottom_for_item, HitTarget};
pub use layout::{list_width as list_width_for_area, NARROW_BREAK as layout_narrow_break};
pub use theme::{
    active_theme_info, load_theme, set_ui_scale, ui_scale, zoom_in, zoom_out, Theme,
    ThemeLoadResult,
};

/// Load theme for startup/config without tripping debug `nearest_ansi` when `NO_COLOR` is set.
pub fn bootstrap_theme(preferred: Option<&str>) -> ThemeLoadResult {
    let no_color = std::env::var("NO_COLOR").is_ok();
    let saved_ct = std::env::var("COLORTERM").ok();
    if no_color {
        std::env::remove_var("NO_COLOR");
    }
    if saved_ct
        .as_deref()
        .is_none_or(|c| !c.contains("truecolor") && !c.contains("24bit"))
    {
        std::env::set_var("COLORTERM", "truecolor");
    }
    let mut result = load_theme(preferred);
    if no_color {
        std::env::set_var("NO_COLOR", "1");
        result.theme.no_color = true;
    }
    match saved_ct {
        Some(v) => std::env::set_var("COLORTERM", v),
        None => std::env::remove_var("COLORTERM"),
    }
    result
}
pub use time::{format_clock, format_day_separator, format_relative, ClockFormat};

/// Draw one full frame from the view model (chat list, thread, composer,
/// status bar, overlays).
///
/// Returns a rect where a pixel-protocol image (Kitty/Sixel/iTerm) should be
/// painted after this call, if any.
pub fn draw(frame: &mut Frame, vm: &ViewModel) -> Option<Rect> {
    let area = frame.area();
    let theme = theme::Theme::current();
    let offset_secs = Local::now().offset().local_minus_utc();

    paint::fill_bg(frame, area, theme);

    let dock_w = composer_area_width(area, vm.focus);
    let composer_h = if vm.thread.is_some() && area.width >= layout::MIN_COLS {
        composer_rows(vm, dock_w)
    } else {
        0
    };
    let ai_h = if vm.thread.is_some() && area.width >= layout::MIN_COLS {
        vm.ai_strip
            .as_ref()
            .map(|s| ai_strip::ai_strip_row_count(s, dock_w))
            .unwrap_or(0)
    } else {
        0
    };

    let operate_h = if vm.operate_banner.is_some() {
        operate_banner::OPERATE_ROWS
    } else {
        0
    };
    let ui_layout = layout::compute_layout(area, vm.focus, composer_h, ai_h, operate_h);

    if ui_layout.too_small {
        draw_too_small(frame, area, theme);
        return None;
    }

    if let Some(list) = ui_layout.list {
        chat_list::draw_chat_list(frame, vm, list, &ui_layout, theme, offset_secs);
    }

    if let Some(div) = ui_layout.divider {
        paint::fill_rect(
            frame,
            div,
            ratatui::style::Style::default().bg(theme.border_color),
        );
    }

    let mut graphics_area = None;
    if let Some(thread_area) = ui_layout.thread {
        if let Some(ref thread) = vm.thread {
            graphics_area = thread::draw_thread(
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

    if let (Some(strip_area), Some(strip)) = (ui_layout.ai_strip, vm.ai_strip.as_ref()) {
        ai_strip::draw_ai_strip(frame, vm, strip, strip_area, theme);
    }

    if let Some(comp) = ui_layout.composer {
        let set_cursor = vm.overlay.is_none();
        composer::draw_composer(frame, vm, comp, theme, set_cursor);
    }

    if let Some(op) = ui_layout.operate {
        operate_banner::draw_operate_banner(frame, vm, op, theme);
    }

    status_bar::draw_status_bar(frame, vm, ui_layout.status, theme);

    if vm.overlay.is_some() {
        overlays::draw_overlays(frame, vm, area, theme);
    }

    effects::draw_toast(frame, vm, area, theme);
    graphics_area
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

    let dock_w = composer_area_width(area, vm.focus);
    let composer_h = composer_rows(vm, dock_w);
    let ai_h = vm
        .ai_strip
        .as_ref()
        .map(|s| ai_strip::ai_strip_row_count(s, dock_w))
        .unwrap_or(0);
    let operate_h = if vm.operate_banner.is_some() {
        operate_banner::OPERATE_ROWS
    } else {
        0
    };
    let ui = layout::compute_layout(area, vm.focus, composer_h, ai_h, operate_h);

    let Some(thread_rect) = ui.thread else {
        return ThreadMetrics::default();
    };

    let inner_w = thread_rect.width;
    let inner_h = thread_rect
        .height
        .saturating_sub(thread::THREAD_HEADER_ROWS);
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
        area.width
            .saturating_sub(list_w)
            .saturating_sub(layout::DIVIDER_COLS)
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
    paint::fill_rect(frame, area, ratatui::style::Style::default().bg(theme.bg));

    let header_h = thread::THREAD_HEADER_ROWS.min(area.height);
    let title_h = 1u16.min(header_h);
    let title = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: title_h,
    };
    paint::fill_rect(frame, title, theme.style_header());
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            " Conversation",
            theme.style_title(),
        ))),
        title,
    );
    if header_h >= 2 {
        let rule = Rect {
            x: area.x,
            y: area.y.saturating_add(1),
            width: area.width,
            height: 1,
        };
        paint::fill_rect(
            frame,
            rule,
            ratatui::style::Style::default().bg(theme.border_color),
        );
    }

    let inner = Rect {
        x: area.x,
        y: area.y.saturating_add(header_h),
        width: area.width,
        height: area.height.saturating_sub(header_h),
    };
    let _focused = vm.focus == crate::viewmodel::Focus::Thread && vm.overlay.is_none();
    let p = Paragraph::new("Select a chat and press Enter to open.").style(theme.style_muted());
    frame.render_widget(p, inner);
}
