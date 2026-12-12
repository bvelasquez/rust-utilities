//! Shared layout splits for draw and metrics.

use ratatui::layout::{Constraint, Direction, Layout, Rect};

use super::theme::Theme;

pub const STATUS_ROWS: u16 = 1;
pub const MIN_COLS: u16 = 20;
pub const MIN_ROWS: u16 = 6;
pub const NARROW_BREAK: u16 = 80;
pub const LIST_MIN: u16 = 22;
pub const LIST_MAX: u16 = 48;
/// Vertical hairline between chat list and thread.
pub const DIVIDER_COLS: u16 = 1;
/// Blank row between thread body and composer / AI strip.
pub const COMPOSER_GAP: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiLayout {
    pub too_small: bool,
    pub narrow: bool,
    pub show_list: bool,
    pub show_thread: bool,
    pub body: Rect,
    pub operate: Option<Rect>,
    pub status: Rect,
    pub list: Option<Rect>,
    /// 1-col separator between list and thread (wide layout only).
    pub divider: Option<Rect>,
    pub thread: Option<Rect>,
    pub ai_strip: Option<Rect>,
    pub composer: Option<Rect>,
    pub composer_height: u16,
    pub ai_strip_height: u16,
}

pub fn compute_layout(
    area: Rect,
    focus: crate::viewmodel::Focus,
    composer_height: u16,
    ai_strip_height: u16,
    operate_rows: u16,
) -> UiLayout {
    if area.width < MIN_COLS || area.height < MIN_ROWS {
        let status = Rect::default();
        return UiLayout {
            too_small: true,
            narrow: true,
            show_list: false,
            show_thread: false,
            body: area,
            operate: None,
            status,
            list: None,
            divider: None,
            thread: None,
            ai_strip: None,
            composer: None,
            composer_height,
            ai_strip_height,
        };
    }

    let operate_rows = operate_rows.min(area.height.saturating_sub(STATUS_ROWS));
    let mut v_constraints = vec![Constraint::Min(1)];
    if operate_rows > 0 {
        v_constraints.push(Constraint::Length(operate_rows));
    }
    v_constraints.push(Constraint::Length(STATUS_ROWS));
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(v_constraints)
        .split(area);
    let body = chunks[0];
    let (operate, status) = if operate_rows > 0 {
        (Some(chunks[1]), chunks[2])
    } else {
        (None, chunks[1])
    };

    let narrow = area.width < NARROW_BREAK;
    let show_list = !narrow || focus == crate::viewmodel::Focus::ChatList;
    let show_thread = !narrow || focus != crate::viewmodel::Focus::ChatList;

    let (list, divider, thread_block) = if narrow {
        if show_list {
            (Some(body), None, None)
        } else {
            (None, None, Some(body))
        }
    } else {
        let list_w = list_width(area.width);
        let h = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(list_w),
                Constraint::Length(DIVIDER_COLS),
                Constraint::Min(1),
            ])
            .split(body);
        (Some(h[0]), Some(h[1]), Some(h[2]))
    };

    let (thread, ai_strip, composer) = if let Some(tb) = thread_block {
        let dock_h = composer_height.saturating_add(ai_strip_height);
        if composer_height == 0 && ai_strip_height == 0 {
            (Some(tb), None, None)
        } else if dock_h >= tb.height {
            // Prefer composer; collapse strip if needed.
            if composer_height >= tb.height {
                (None, None, Some(tb))
            } else {
                let strip_h = ai_strip_height.min(tb.height.saturating_sub(composer_height));
                let v = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([
                        Constraint::Length(strip_h),
                        Constraint::Length(composer_height.min(tb.height.saturating_sub(strip_h))),
                    ])
                    .split(tb);
                (
                    None,
                    if strip_h > 0 { Some(v[0]) } else { None },
                    Some(v[1]),
                )
            }
        } else {
            let wanted_gap = if Theme::current().list_row_height() >= 4 {
                COMPOSER_GAP.saturating_add(1)
            } else {
                COMPOSER_GAP
            };
            let gap = wanted_gap.min(tb.height.saturating_sub(dock_h + 1));
            let v = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(1),
                    Constraint::Length(gap),
                    Constraint::Length(ai_strip_height),
                    Constraint::Length(composer_height),
                ])
                .split(tb);
            (
                Some(v[0]),
                if ai_strip_height > 0 {
                    Some(v[2])
                } else {
                    None
                },
                if composer_height > 0 {
                    Some(v[3])
                } else {
                    None
                },
            )
        }
    } else {
        (None, None, None)
    };

    UiLayout {
        too_small: false,
        narrow,
        show_list,
        show_thread,
        body,
        operate,
        status,
        list,
        divider,
        thread,
        ai_strip,
        composer,
        composer_height,
        ai_strip_height,
    }
}

pub fn list_width(total: u16) -> u16 {
    let pct = Theme::current().list_width_pct;
    let w = (total as u32 * pct as u32 / 100) as u16;
    w.clamp(LIST_MIN, LIST_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewmodel::Focus;

    #[test]
    fn collapsed_ai_strip_has_no_rect() {
        let area = Rect::new(0, 0, 120, 40);
        let ui = compute_layout(area, Focus::Composer, 4, 0, 0);
        assert!(ui.ai_strip.is_none());
        assert!(ui.composer.is_some());
        assert!(ui.thread.is_some());
    }

    #[test]
    fn visible_ai_strip_sits_above_composer() {
        let area = Rect::new(0, 0, 120, 40);
        let ui = compute_layout(area, Focus::Composer, 4, 5, 0);
        let strip = ui.ai_strip.expect("strip");
        let comp = ui.composer.expect("composer");
        assert_eq!(strip.height, 5);
        assert_eq!(comp.height, 4);
        assert!(strip.y + strip.height <= comp.y);
    }
}
