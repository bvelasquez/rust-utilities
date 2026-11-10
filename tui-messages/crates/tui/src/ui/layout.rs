//! Shared layout splits for draw and metrics.

use ratatui::layout::{Constraint, Direction, Layout, Rect};

pub const STATUS_ROWS: u16 = 1;
pub const MIN_COLS: u16 = 20;
pub const MIN_ROWS: u16 = 6;
pub const NARROW_BREAK: u16 = 80;
pub const LIST_MIN: u16 = 24;
pub const LIST_MAX: u16 = 40;
pub const LIST_FRAC_PERCENT: u16 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiLayout {
    pub too_small: bool,
    pub narrow: bool,
    pub show_list: bool,
    pub show_thread: bool,
    pub body: Rect,
    pub status: Rect,
    pub list: Option<Rect>,
    pub thread: Option<Rect>,
    pub composer: Option<Rect>,
    pub composer_height: u16,
}

pub fn compute_layout(
    area: Rect,
    focus: crate::viewmodel::Focus,
    composer_height: u16,
) -> UiLayout {
    if area.width < MIN_COLS || area.height < MIN_ROWS {
        let status = Rect::default();
        return UiLayout {
            too_small: true,
            narrow: true,
            show_list: false,
            show_thread: false,
            body: area,
            status,
            list: None,
            thread: None,
            composer: None,
            composer_height,
        };
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(STATUS_ROWS)])
        .split(area);
    let body = chunks[0];
    let status = chunks[1];

    let narrow = area.width < NARROW_BREAK;
    let show_list = !narrow || focus == crate::viewmodel::Focus::ChatList;
    let show_thread = !narrow || focus != crate::viewmodel::Focus::ChatList;

    let (list, thread_block) = if narrow {
        if show_list {
            (Some(body), None)
        } else {
            (None, Some(body))
        }
    } else {
        let list_w = list_width(area.width);
        let h = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(list_w), Constraint::Min(1)])
            .split(body);
        (Some(h[0]), Some(h[1]))
    };

    let (thread, composer) = if let Some(tb) = thread_block {
        if composer_height >= tb.height {
            (None, Some(tb))
        } else if composer_height == 0 {
            (Some(tb), None)
        } else {
            let v = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(1), Constraint::Length(composer_height)])
                .split(tb);
            (Some(v[0]), Some(v[1]))
        }
    } else {
        (None, None)
    };

    UiLayout {
        too_small: false,
        narrow,
        show_list,
        show_thread,
        body,
        status,
        list,
        thread,
        composer,
        composer_height,
    }
}

pub fn list_width(total: u16) -> u16 {
    let pct = (total as u32 * LIST_FRAC_PERCENT as u32 / 100) as u16;
    pct.clamp(LIST_MIN, LIST_MAX)
}
