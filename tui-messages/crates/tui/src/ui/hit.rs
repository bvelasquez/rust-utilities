//! Mouse hit-testing against the same layout used for draw.

use chrono::Local;
use ratatui::layout::Rect;

use crate::viewmodel::{Focus, ThreadItem, ThreadView, ViewModel};

use super::ai_strip;
use super::chat_list;
use super::composer_rows;
use super::layout::{self, UiLayout};
use super::theme::Theme;
use super::thread::THREAD_HEADER_ROWS;
use super::thread_layout::ThreadLayoutCtx;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    ListRow {
        /// Index into the currently visible/filtered chat list (`ViewModel.chats`).
        index: usize,
    },
    /// Thread pane, but not on a specific bubble (header / empty / gap).
    ThreadBody,
    /// A concrete thread item (usually a bubble) under the cursor.
    ThreadMessage {
        item_index: usize,
    },
    Composer,
    AiStrip,
    AiReplyChip {
        index: usize,
    },
    Status,
    Outside,
}

/// Map a screen cell to a UI target.
pub fn hit_test(vm: &ViewModel, area: Rect, column: u16, row: u16) -> HitTarget {
    let theme = Theme::current();
    let (composer_h, ai_h) = dock_heights(vm, area);
    let operate_h = if vm.operate_banner.is_some() {
        super::operate_banner::OPERATE_ROWS
    } else {
        0
    };
    let ui = layout::compute_layout(area, vm.focus, composer_h, ai_h, operate_h);
    if ui.too_small {
        return HitTarget::Outside;
    }

    if contains(ui.status, column, row) {
        return HitTarget::Status;
    }
    if let Some(comp) = ui.composer {
        if contains(comp, column, row) {
            return HitTarget::Composer;
        }
    }
    if let Some(strip) = ui.ai_strip {
        if contains(strip, column, row) {
            if let Some(ref s) = vm.ai_strip {
                if let Some(idx) = ai_strip::chip_at(s, strip, column, row) {
                    return HitTarget::AiReplyChip { index: idx };
                }
            }
            return HitTarget::AiStrip;
        }
    }
    if let Some(list) = ui.list {
        if contains(list, column, row) {
            return hit_list_row(vm, &ui, list, column, row, theme);
        }
    }
    if let Some(thread_rect) = ui.thread {
        if contains(thread_rect, column, row) {
            return hit_thread(vm, thread_rect, column, row);
        }
    }
    HitTarget::Outside
}

fn dock_heights(vm: &ViewModel, area: Rect) -> (u16, u16) {
    if vm.thread.is_none() || area.width < layout::MIN_COLS {
        return (0, 0);
    }
    let composer_w = if area.width < layout::NARROW_BREAK {
        area.width
    } else {
        let list_w = layout::list_width(area.width);
        area.width
            .saturating_sub(list_w)
            .saturating_sub(layout::DIVIDER_COLS)
    };
    let composer_h = composer_rows(vm, composer_w);
    let ai_h = vm
        .ai_strip
        .as_ref()
        .map(|s| ai_strip::ai_strip_row_count(s, composer_w))
        .unwrap_or(0);
    (composer_h, ai_h)
}

fn hit_thread(vm: &ViewModel, thread_rect: Rect, column: u16, row: u16) -> HitTarget {
    let Some(thread) = vm.thread.as_ref() else {
        return HitTarget::ThreadBody;
    };
    let body = thread_body_area(thread_rect);
    if !contains(body, column, row) || body.height == 0 || body.width == 0 {
        return HitTarget::ThreadBody;
    }

    let offset_secs = Local::now().offset().local_minus_utc();
    let ctx = ThreadLayoutCtx::new(thread, body.width, vm.unicode, vm.now_ms, offset_secs);
    let total = ctx.total_line_count();
    if total == 0 {
        return HitTarget::ThreadBody;
    }
    let viewport = body.height as usize;
    let max_scroll = total.saturating_sub(viewport);
    let scroll = thread.scroll_from_bottom.min(max_scroll);
    let start = total.saturating_sub(viewport + scroll);
    let rel = row.saturating_sub(body.y) as usize;
    let line_idx = start + rel;
    if line_idx >= total {
        return HitTarget::ThreadBody;
    }
    let slice = ctx.slice_lines(line_idx, line_idx + 1);
    match slice.first() {
        Some(line) if line.item_index != usize::MAX => {
            if matches!(
                thread.items.get(line.item_index),
                Some(ThreadItem::Bubble(_))
            ) {
                HitTarget::ThreadMessage {
                    item_index: line.item_index,
                }
            } else {
                HitTarget::ThreadBody
            }
        }
        _ => HitTarget::ThreadBody,
    }
}

fn hit_list_row(
    vm: &ViewModel,
    ui: &UiLayout,
    list: Rect,
    _column: u16,
    row: u16,
    theme: &Theme,
) -> HitTarget {
    match chat_list::chat_index_at_y(vm, list, row, theme, ui.narrow) {
        Some(index) => HitTarget::ListRow { index },
        None => HitTarget::Outside,
    }
}

fn contains(area: Rect, column: u16, row: u16) -> bool {
    column >= area.x
        && row >= area.y
        && column < area.x.saturating_add(area.width)
        && row < area.y.saturating_add(area.height)
}

/// Body rect under the thread header (for scroll hit helpers).
pub fn thread_body_area(thread: Rect) -> Rect {
    Rect {
        x: thread.x,
        y: thread.y.saturating_add(THREAD_HEADER_ROWS),
        width: thread.width,
        height: thread.height.saturating_sub(THREAD_HEADER_ROWS),
    }
}

#[allow(dead_code)]
pub fn focus_for_hit(hit: HitTarget) -> Option<Focus> {
    match hit {
        HitTarget::ListRow { .. } => Some(Focus::ChatList),
        HitTarget::ThreadBody | HitTarget::ThreadMessage { .. } => Some(Focus::Thread),
        HitTarget::Composer | HitTarget::AiStrip | HitTarget::AiReplyChip { .. } => {
            Some(Focus::Composer)
        }
        HitTarget::Status | HitTarget::Outside => None,
    }
}

/// Convert a thread `items` index into `thread_sel_from_bottom` (0 = newest bubble).
pub fn sel_from_bottom_for_item(thread: &ThreadView, item_index: usize) -> Option<usize> {
    let bubbles: Vec<usize> = thread
        .items
        .iter()
        .enumerate()
        .filter_map(|(i, it)| matches!(it, ThreadItem::Bubble(_)).then_some(i))
        .collect();
    let pos = bubbles.iter().position(|&i| i == item_index)?;
    Some(bubbles.len() - 1 - pos)
}
