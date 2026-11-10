//! Grapheme-aware wrapping and truncation by display width.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const ELLIPSIS: &str = "…";

/// Wrap `text` into lines at most `max_width` display columns (0 => empty vec).
pub fn wrap_lines(text: &str, max_width: u16) -> Vec<String> {
    if max_width == 0 {
        return vec![];
    }
    if text.is_empty() {
        return vec![String::new()];
    }

    if text.contains('\n') {
        let mut out = Vec::new();
        for part in text.split('\n') {
            out.extend(wrap_lines(part, max_width));
        }
        if out.is_empty() {
            out.push(String::new());
        }
        return out;
    }

    let mw = max_width as usize;

    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_w = 0usize;

    for word in split_words(text) {
        let word_w = word.width();
        if word_w > mw {
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                current_w = 0;
            }
            hard_wrap_graphemes(word, mw, &mut lines);
            continue;
        }

        let sep_w = if current.is_empty() { 0 } else { 1 };
        if current_w + sep_w + word_w <= mw {
            if !current.is_empty() {
                current.push(' ');
                current_w += 1;
            }
            current.push_str(word);
            current_w += word_w;
        } else if current.is_empty() {
            lines.push(word.to_string());
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(word);
            current_w = word_w;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Number of wrapped lines without storing all strings.
pub fn wrap_line_count(text: &str, max_width: u16) -> usize {
    wrap_lines(text, max_width).len()
}

/// Truncate to `max_width` columns, appending `…` if needed.
pub fn truncate_ellipsis(text: &str, max_width: u16) -> String {
    if max_width == 0 {
        return String::new();
    }
    let mw = max_width as usize;
    if text.width() <= mw {
        return text.to_string();
    }
    let ell_w = ELLIPSIS.width();
    let budget = mw.saturating_sub(ell_w);
    if budget == 0 {
        return ELLIPSIS.to_string();
    }
    let mut out = String::new();
    let mut w = 0usize;
    for g in text.graphemes(true) {
        let gw = g.width();
        if w + gw > budget {
            break;
        }
        out.push_str(g);
        w += gw;
    }
    out.push_str(ELLIPSIS);
    out
}

fn split_words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut start = 0;
    let mut in_word = false;
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            if in_word {
                words.push(&text[start..i]);
                in_word = false;
            }
        } else if !in_word {
            start = i;
            in_word = true;
        }
    }
    if in_word {
        words.push(&text[start..]);
    }
    words
}

fn hard_wrap_graphemes(word: &str, mw: usize, lines: &mut Vec<String>) {
    let mut current = String::new();
    let mut w = 0usize;
    for g in word.graphemes(true) {
        let gw = g.width();
        if gw > mw {
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                w = 0;
            }
            lines.push(g.to_string());
            continue;
        }
        if w + gw > mw {
            lines.push(std::mem::take(&mut current));
            w = 0;
        }
        current.push_str(g);
        w += gw;
    }
    if !current.is_empty() {
        lines.push(current);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_cjk() {
        let lines = wrap_lines("你好世界", 4);
        assert!(lines.len() >= 2);
    }

    #[test]
    fn truncates_wide() {
        let s = truncate_ellipsis("hello world", 8);
        assert!(s.contains('…'));
    }
}
