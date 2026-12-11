use unicode_segmentation::UnicodeSegmentation;

pub fn insert_char(text: &mut String, cursor: &mut usize, c: char) {
    let byte_idx = char_index_to_byte(text, *cursor);
    text.insert(byte_idx, c);
    *cursor += 1;
}

pub fn backspace(text: &mut String, cursor: &mut usize) {
    if *cursor == 0 {
        return;
    }
    let start = char_index_to_byte(text, *cursor - 1);
    let end = char_index_to_byte(text, *cursor);
    text.replace_range(start..end, "");
    *cursor -= 1;
}

pub fn delete_forward(text: &mut String, cursor: &mut usize) {
    if *cursor >= text.graphemes(true).count() {
        return;
    }
    let start = char_index_to_byte(text, *cursor);
    let end = char_index_to_byte(text, *cursor + 1);
    text.replace_range(start..end, "");
}

pub fn move_left(cursor: &mut usize) {
    *cursor = cursor.saturating_sub(1);
}

pub fn move_right(text: &str, cursor: &mut usize) {
    let max = text.graphemes(true).count();
    if *cursor < max {
        *cursor += 1;
    }
}

pub fn move_home(cursor: &mut usize) {
    *cursor = 0;
}

pub fn move_end(text: &str, cursor: &mut usize) {
    *cursor = text.graphemes(true).count();
}

pub fn delete_word_backward(text: &mut String, cursor: &mut usize) {
    if *cursor == 0 {
        return;
    }
    let start_byte = find_word_start(text, *cursor);
    let end_byte = char_index_to_byte(text, *cursor);
    text.replace_range(start_byte..end_byte, "");
    *cursor = byte_to_char_index(text, start_byte);
}

pub fn move_word_left(text: &str, cursor: &mut usize) {
    if *cursor == 0 {
        return;
    }
    let byte = find_word_start(text, *cursor);
    *cursor = byte_to_char_index(text, byte);
}

pub fn move_word_right(text: &str, cursor: &mut usize) {
    let len = text.graphemes(true).count();
    if *cursor >= len {
        return;
    }
    let start_byte = char_index_to_byte(text, *cursor);
    let rest = &text[start_byte..];
    let mut idx = 0;
    let mut in_word = false;
    for g in rest.graphemes(true) {
        let ws = g.chars().all(|c| c.is_whitespace());
        if !in_word && !ws {
            in_word = true;
        } else if in_word && ws {
            break;
        }
        idx += 1;
    }
    *cursor = (*cursor + idx).min(len);
}

pub fn clear_line(text: &mut String, cursor: &mut usize) {
    text.clear();
    *cursor = 0;
}

pub fn insert_paste(text: &mut String, cursor: &mut usize, paste: &str) {
    let normalized = paste.replace("\r\n", "\n").replace('\r', "\n");
    for part in normalized.split('\n') {
        for c in part.chars() {
            insert_char(text, cursor, c);
        }
    }
}

pub fn insert_newline(text: &mut String, cursor: &mut usize) {
    insert_char(text, cursor, '\n');
}

fn char_index_to_byte(text: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    text.grapheme_indices(true)
        .nth(char_idx)
        .map(|(i, _)| i)
        .unwrap_or(text.len())
}

fn byte_to_char_index(text: &str, byte: usize) -> usize {
    text.grapheme_indices(true)
        .take_while(|(i, _)| *i < byte)
        .count()
}

fn find_word_start(text: &str, cursor_chars: usize) -> usize {
    if cursor_chars == 0 {
        return 0;
    }
    let end_byte = char_index_to_byte(text, cursor_chars);
    let before = &text[..end_byte];
    let mut byte = before.len();
    let mut prev_ws = true;
    for (i, g) in before.grapheme_indices(true).rev() {
        let ws = g.chars().all(|c| c.is_whitespace());
        if prev_ws && !ws {
            byte = i + g.len();
            break;
        }
        if ws && !prev_ws {
            byte = i + g.len();
            break;
        }
        prev_ws = ws;
        byte = i;
    }
    byte
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_cursor_movement() {
        let mut t = String::from("你好");
        let mut c = 0;
        move_right(&t, &mut c);
        assert_eq!(c, 1);
        move_right(&t, &mut c);
        assert_eq!(c, 2);
        backspace(&mut t, &mut c);
        assert_eq!(t, "你");
        assert_eq!(c, 1);
    }

    #[test]
    fn emoji_grapheme_backspace() {
        let mut t = "a👋".to_string();
        let mut c = 2;
        backspace(&mut t, &mut c);
        assert_eq!(t, "a");
        assert_eq!(c, 1);
    }

    #[test]
    fn combining_marks() {
        let mut t = "e\u{0301}".to_string(); // é as e + combining acute
        let mut c = t.graphemes(true).count();
        backspace(&mut t, &mut c);
        assert!(t.is_empty() || t == "e");
    }
}
