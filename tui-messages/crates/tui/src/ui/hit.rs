//! Mouse hit-testing against the same layout used for draw.

use chrono::Local;
use ratatui::layout::Rect;

use crate::viewmodel::{Focus, ThreadItem, ThreadView, ViewModel};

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
    Status,
    Outside,
}

/// Map a screen cell to a UI target.
pub fn hit_test(vm: &ViewModel, area: Rect, column: u16, row: u16) -> HitTarget {
    let theme = Theme::current();
    let composer_h = if vm.thread.is_some() && area.width >= layout::MIN_COLS {
        let list_w = if area.width < layout::NARROW_BREAK {
            area.width
        } else {
            layout::list_width(area.width)
        };
        let composer_w = if area.width < layout::NARROW_BREAK {
            area.width
        } else {
            area.width
                .saturating_sub(list_w)
                .saturating_sub(layout::DIVIDER_COLS)
        };
        composer_rows(vm, composer_w)
    } else {
        0
    };
    let ui = layout::compute_layout(area, vm.focus, composer_h);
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

fn hit_thread(vm: &ViewModel, thread_rect: Rect, column: u16, row: u16) -> HitTarget {
    let Some(thread) = vm.thread.as_ref() else {
        return HitTarget::ThreadBody;
    };
    let body = thread_body_area(thread_rect);
    if !contains(body, column, row) || body.height == 0 || body.width == 0 {
        return HitTarget::ThreadBody;
    }

    let offset_secs = Local::now().offset().local_minus_utc();
    let ctx = ThreadLayoutCtx::new(
        thread,
        body.width,
        vm.unicode,
        vm.now_ms,
        offset_secs,
    );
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
            // Only treat real bubbles as copy/select targets.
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
    let mut inner = list;
    let show_header = !ui.narrow && inner.height > 2;
    if show_header {
        let header_h = 1u16.min(inner.height);
        if row < inner.y.saturating_add(header_h) {
            return HitTarget::Outside;
        }
        inner.y = inner.y.saturating_add(header_h);
        inner.height = inner.height.saturating_sub(header_h);
    }
    if inner.height == 0 || vm.chats.is_empty() {
        return HitTarget::Outside;
    }

    let row_h = theme.list_row_height().max(2);
    let selected = vm
        .selected_chat
        .unwrap_or(0)
        .min(vm.chats.len().saturating_sub(1));
    let visible_rows = (inner.height / row_h).max(1) as usize;
    let scroll_row = selected.saturating_sub(visible_rows.saturating_sub(1));

    if row < inner.y {
        return HitTarget::Outside;
    }
    let rel = row.saturating_sub(inner.y);
    let idx_in_view = (rel / row_h) as usize;
    let index = scroll_row + idx_in_view;
    if index < vm.chats.len() {
        HitTarget::ListRow { index }
    } else {
        HitTarget::Outside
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

pub fn focus_for_hit(hit: HitTarget) -> Option<Focus> {
    match hit {
        HitTarget::ListRow { .. } => Some(Focus::ChatList),
        HitTarget::ThreadBody | HitTarget::ThreadMessage { .. } => Some(Focus::Thread),
        HitTarget::Composer => Some(Focus::Composer),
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
