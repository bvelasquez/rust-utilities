//! Thread line model shared by draw and [`super::thread_metrics`].

use crate::viewmodel::{Bubble, BubbleStatus, ThreadItem, ThreadView};

use super::glyphs::Glyphs;
use super::time::{format_clock, format_day_separator, ClockFormat};
use super::wrap::{wrap_line_count, wrap_lines};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadLineKind {
    HintOlder,
    HintLoading,
    DaySeparator,
    System,
    SenderLabel,
    BubbleLine { is_from_me: bool, line_index: usize },
    BubbleTime,
    BubbleStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadLine {
    pub kind: ThreadLineKind,
    pub text: String,
    pub item_index: usize,
}

pub struct ThreadLayoutCtx<'a> {
    pub thread: &'a ThreadView,
    pub inner_width: u16,
    pub _unicode: bool,
    pub now_ms: i64,
    pub offset_secs: i32,
    pub glyphs: Glyphs,
}

impl<'a> ThreadLayoutCtx<'a> {
    pub fn new(
        thread: &'a ThreadView,
        inner_width: u16,
        unicode: bool,
        now_ms: i64,
        offset_secs: i32,
    ) -> Self {
        Self {
            thread,
            inner_width,
            _unicode: unicode,
            now_ms,
            offset_secs,
            glyphs: Glyphs::new(unicode),
        }
    }

    pub fn bubble_max_width(&self) -> u16 {
        let w = self.inner_width;
        let pct = (w as u32 * 75 / 100).max(1) as u16;
        pct.min(w.saturating_sub(2))
    }

    pub fn total_line_count(&self) -> usize {
        let mut n = 0usize;
        if self.thread.has_older || self.thread.loading_older {
            n += 1;
        }
        for (i, item) in self.thread.items.iter().enumerate() {
            n += self.item_line_count(i, item);
        }
        n
    }

    pub fn item_line_count(&self, _item_index: usize, item: &ThreadItem) -> usize {
        match item {
            ThreadItem::DaySeparator { .. } => 1,
            ThreadItem::System { .. } => 1,
            ThreadItem::Bubble(b) => self.bubble_line_count(b),
        }
    }

    fn bubble_line_count(&self, b: &Bubble) -> usize {
        if b.retracted {
            return 1;
        }
        let mut n = 0usize;
        if b.sender_label.is_some() {
            n += 1;
        }
        let mw = self.bubble_max_width().saturating_sub(2);
        let body = if b.text.is_empty() {
            " "
        } else {
            b.text.as_str()
        };
        n += wrap_line_count(body, mw);
        n += 1; // time
        if b.is_from_me {
            let status = bubble_status_text(&self.glyphs, &b.status);
            if !status.is_empty() {
                n += 1;
            }
            if matches!(b.status, BubbleStatus::Failed { .. }) {
                n += 1;
            }
        }
        n
    }

    /// Build only the lines in `[start, end)` for viewport culling.
    pub fn slice_lines(&self, start: usize, end: usize) -> Vec<ThreadLine> {
        if end <= start {
            return vec![];
        }
        let mut lines = Vec::new();
        let mut idx = 0usize;

        let push_hint = |lines: &mut Vec<ThreadLine>, idx: &mut usize, start: usize, end: usize| {
            if self.thread.has_older {
                if *idx >= start && *idx < end {
                    lines.push(ThreadLine {
                        kind: ThreadLineKind::HintOlder,
                        text: format!("{} older messages", self.glyphs.scroll_up()),
                        item_index: usize::MAX,
                    });
                }
                *idx += 1;
            } else if self.thread.loading_older {
                if *idx >= start && *idx < end {
                    lines.push(ThreadLine {
                        kind: ThreadLineKind::HintLoading,
                        text: format!("{} loading older…", self.glyphs.scroll_up()),
                        item_index: usize::MAX,
                    });
                }
                *idx += 1;
            }
        };

        push_hint(&mut lines, &mut idx, start, end);
        if idx >= end {
            return lines;
        }

        for (i, item) in self.thread.items.iter().enumerate() {
            let count = self.item_line_count(i, item);
            if idx + count <= start {
                idx += count;
                continue;
            }
            if idx >= end {
                break;
            }
            let item_lines = self.item_lines(i, item);
            for (off, line) in item_lines.into_iter().enumerate() {
                let global = idx + off;
                if global >= start && global < end {
                    lines.push(line);
                }
            }
            idx += count;
        }
        lines
    }

    fn item_lines(&self, item_index: usize, item: &ThreadItem) -> Vec<ThreadLine> {
        match item {
            ThreadItem::DaySeparator { ms } => vec![ThreadLine {
                kind: ThreadLineKind::DaySeparator,
                text: format_day_separator(*ms, self.now_ms, self.offset_secs),
                item_index,
            }],
            ThreadItem::System { text } => vec![ThreadLine {
                kind: ThreadLineKind::System,
                text: text.clone(),
                item_index,
            }],
            ThreadItem::Bubble(b) => self.bubble_lines(item_index, b),
        }
    }

    fn bubble_lines(&self, item_index: usize, b: &Bubble) -> Vec<ThreadLine> {
        let mut out = Vec::new();
        if b.retracted {
            out.push(ThreadLine {
                kind: ThreadLineKind::BubbleLine {
                    is_from_me: b.is_from_me,
                    line_index: 0,
                },
                text: "Message retracted".into(),
                item_index,
            });
            return out;
        }

        if let Some(ref label) = b.sender_label {
            out.push(ThreadLine {
                kind: ThreadLineKind::SenderLabel,
                text: label.clone(),
                item_index,
            });
        }

        let mw = self.bubble_max_width().saturating_sub(2);
        let body = if b.text.is_empty() {
            " "
        } else {
            b.text.as_str()
        };
        for (li, line) in wrap_lines(body, mw).into_iter().enumerate() {
            out.push(ThreadLine {
                kind: ThreadLineKind::BubbleLine {
                    is_from_me: b.is_from_me,
                    line_index: li,
                },
                text: line,
                item_index,
            });
        }

        let mut time = format_clock(b.sent_ms, self.offset_secs, ClockFormat::H24);
        if b.edited {
            time.push_str(" · edited");
        }

        out.push(ThreadLine {
            kind: ThreadLineKind::BubbleTime,
            text: time,
            item_index,
        });

        if b.is_from_me {
            let status = bubble_status_text(&self.glyphs, &b.status);
            if !status.is_empty() {
                out.push(ThreadLine {
                    kind: ThreadLineKind::BubbleStatus,
                    text: status,
                    item_index,
                });
            }
            if let BubbleStatus::Failed { reason } = &b.status {
                let fail = format!(
                    "{} Failed: {} — press r to retry",
                    self.glyphs.failed(),
                    reason
                );
                out.push(ThreadLine {
                    kind: ThreadLineKind::BubbleStatus,
                    text: fail,
                    item_index,
                });
            }
        }

        out
    }
}

pub fn bubble_status_text(glyphs: &Glyphs, status: &BubbleStatus) -> String {
    match status {
        BubbleStatus::None => String::new(),
        BubbleStatus::Pending => "sending…".into(),
        BubbleStatus::Sent => format!("{} sent", glyphs.sent()),
        BubbleStatus::Delivered => format!("{} delivered", glyphs.delivered()),
        BubbleStatus::Read => glyphs.read().into(),
        BubbleStatus::Failed { .. } => String::new(),
    }
}
