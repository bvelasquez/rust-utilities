//! Decoder for `message.attributedBody` (Apple "typedstream" / `streamtyped`).
//!
//! Observed layout on macOS 26 (header `04 0B "streamtyped" 81 E8 03 84 01 40 84 84 84 ...`):
//!
//! ```text
//! ... "NSMutableAttributedString" 00 84 84 "NSAttributedString" 00 84 84 "NSObject" 00 85
//!     92 84 84 84 "NSString" 01 | 94 84 01 2B <len> <utf8 bytes> 86 84 ... "NSDictionary" ...
//! ```
//!
//! So: find the `NSString` class name, then the next `0x2B` ('+', the C-string type tag)
//! and read a typedstream integer length followed by that many UTF-8 bytes.
//! Length encoding: `< 0x80` → 1 byte; `0x81` → u16 LE; `0x82` → u32 LE.

const MARKER: &[u8] = b"NSString";
/// How far past the marker we search for the `+` tag (real data: ~5 bytes).
const TAG_SEARCH_WINDOW: usize = 16;

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Read a typedstream length at `b[0..]`, returning `(len, bytes_consumed)`.
fn read_len(b: &[u8]) -> Option<(usize, usize)> {
    match *b.first()? {
        0x81 => Some((u16::from_le_bytes(b.get(1..3)?.try_into().ok()?) as usize, 3)),
        0x82 => Some((u32::from_le_bytes(b.get(1..5)?.try_into().ok()?) as usize, 5)),
        n if n < 0x80 => Some((n as usize, 1)),
        _ => None,
    }
}

/// Extract the message text from an `attributedBody` blob.
/// Returns `None` if the blob has no recognizable NSString payload.
pub fn decode_attributed_body(blob: &[u8]) -> Option<String> {
    let mut start = 0;
    // Try each NSString occurrence (normally the first one is right).
    while let Some(off) = find(&blob[start..], MARKER) {
        let after = start + off + MARKER.len();
        let window = &blob[after..blob.len().min(after + TAG_SEARCH_WINDOW)];
        if let Some(tag) = window.iter().position(|&b| b == 0x2B) {
            let p = after + tag + 1;
            if let Some((len, used)) = read_len(&blob[p..]) {
                if let Some(bytes) = blob.get(p + used..p + used + len) {
                    return Some(match std::str::from_utf8(bytes) {
                        Ok(s) => s.to_owned(),
                        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
                    });
                }
            }
        }
        start = after;
    }
    None
}

/// True if text is empty once U+FFFC (attachment placeholder) and whitespace are removed.
pub fn is_placeholder_only(s: &str) -> bool {
    s.chars().all(|c| c == '\u{FFFC}' || c.is_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal typedstream blob around `len_bytes` + `text`.
    fn blob(len_bytes: &[u8], text: &[u8]) -> Vec<u8> {
        let mut v = b"\x04\x0bstreamtyped\x81\xe8\x03\x84\x01@\x84\x84\x84\x12NSAttributedString\x00\x84\x84\x08NSObject\x00\x85\x92\x84\x84\x84\x08NSString\x01\x94\x84\x01+".to_vec();
        v.extend_from_slice(len_bytes);
        v.extend_from_slice(text);
        v.extend_from_slice(b"\x86\x84\x02iI\x01\x05\x92\x84\x84\x84\x0cNSDictionary\x00\x94\x84\x01i\x00\x86\x86\x86");
        v
    }

    #[test]
    fn one_byte_length() {
        assert_eq!(decode_attributed_body(&blob(&[5], b"hello")).as_deref(), Some("hello"));
        // 0x7F is the max single-byte length
        let t = vec![b'a'; 0x7F];
        assert_eq!(decode_attributed_body(&blob(&[0x7F], &t)).unwrap().len(), 0x7F);
    }

    #[test]
    fn u16_length() {
        let t = vec![b'x'; 300];
        let out = decode_attributed_body(&blob(&[0x81, 0x2C, 0x01], &t)).unwrap();
        assert_eq!(out.len(), 300);
    }

    #[test]
    fn u32_length() {
        let t = vec![b'y'; 70_000];
        let out = decode_attributed_body(&blob(&[0x82, 0x70, 0x11, 0x01, 0x00], &t)).unwrap();
        assert_eq!(out.len(), 70_000);
    }

    #[test]
    fn utf8_emoji_multibyte() {
        let s = "héllo 👋🏽";
        assert_eq!(decode_attributed_body(&blob(&[s.len() as u8], s.as_bytes())).as_deref(), Some(s));
    }

    #[test]
    fn truncated_and_garbage() {
        assert_eq!(decode_attributed_body(b""), None);
        assert_eq!(decode_attributed_body(b"streamtyped"), None);
        let mut b = blob(&[50], b"short");
        b.truncate(b.len() - 40); // claims 50 bytes, has fewer
        assert_eq!(decode_attributed_body(&b), None);
        assert_eq!(decode_attributed_body(b"NSString\x01\x94\x84\x01+\x81"), None);
    }

    #[test]
    fn placeholder() {
        assert!(is_placeholder_only("\u{FFFC}"));
        assert!(!is_placeholder_only("\u{FFFC} hi"));
    }
}
