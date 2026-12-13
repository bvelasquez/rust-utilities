//! Heuristics for “noise” chats: 2FA / OTP / bank short-code SMS.

use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;
use tm_client::NoiseFilterMode;
use tm_proto::model::ChatKind;
use tm_proto::Chat;

/// Whether a chat should appear given the text filter and noise mode.
///
/// Text filter is Skim-fuzzy over name, participants, guid, and last-message preview.
/// `noise_guids` are client-local manual marks; they union with OTP/bank heuristics.
pub fn chat_passes_filters(
    chat: &Chat,
    text_filter: &str,
    mode: NoiseFilterMode,
    noise_guids: &[String],
) -> bool {
    let text = text_filter.trim();
    let text_ok = text.is_empty() || chat_matches_query(chat, text);
    if !text_ok {
        return false;
    }
    let noise = is_noise_chat(chat, noise_guids);
    match mode {
        NoiseFilterMode::All => true,
        NoiseFilterMode::Hide => !noise,
        NoiseFilterMode::Only => noise,
    }
}

fn chat_matches_query(chat: &Chat, query: &str) -> bool {
    let preview = chat
        .last_message
        .as_ref()
        .map(|m| m.text.as_str())
        .unwrap_or("");
    let participants = chat
        .participants
        .iter()
        .map(|p| p.label())
        .collect::<Vec<_>>()
        .join(" ");
    let haystack = format!("{} {} {} {}", chat.name, participants, chat.guid, preview);
    // Prefer fuzzy; also accept plain substring so short numeric queries still work.
    let q_lower = query.to_lowercase();
    if haystack.to_lowercase().contains(&q_lower) {
        return true;
    }
    let matcher = SkimMatcherV2::default();
    matcher.fuzzy_match(&haystack, query).is_some()
}

/// Manual mark **or** heuristic OTP/bank short-code noise.
pub fn is_noise_chat(chat: &Chat, noise_guids: &[String]) -> bool {
    if noise_guids.iter().any(|g| g == &chat.guid) {
        return true;
    }
    is_heuristic_noise_chat(chat)
}

/// Direct chats that look like short-code OTP / bank alert threads.
pub fn is_heuristic_noise_chat(chat: &Chat) -> bool {
    if chat.kind != ChatKind::Direct {
        return false;
    }

    // Only the Messages handle — contact display names like "Alex" must not count.
    let handle = chat
        .participants
        .first()
        .map(|p| p.handle.as_str())
        .unwrap_or("");
    let short = is_short_code_handle(handle);

    let preview = chat
        .last_message
        .as_ref()
        .map(|m| m.text.as_str())
        .unwrap_or("");
    let otp = looks_like_otp_or_bank(preview);

    if short {
        // Short-code SMS senders are almost always transactional.
        return true;
    }
    // OTP / bank copy from a normal-looking handle (rare) — strong cues only.
    if otp && has_strong_otp_cue(preview) {
        return true;
    }
    if otp && preview_is_generic_alert(preview) && looks_like_service_title(&chat.name) {
        return true;
    }
    false
}

fn is_short_code_handle(raw: &str) -> bool {
    let h = raw.trim();
    if h.is_empty() || h.contains('@') {
        return false;
    }
    if let Some(rest) = h.strip_prefix('+') {
        let digits: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
        // Real E.164 is 10+ digits; short +codes are rare but stay conservative.
        return (4..=8).contains(&digits.len());
    }
    if h.chars().all(|c| c.is_ascii_digit()) {
        return (4..=8).contains(&h.len());
    }
    // Alphanumeric short codes must include a digit (AMZN1, TXT231, …).
    // Pure letter handles like contact-ish labels are not treated as short codes.
    if (3..=12).contains(&h.len())
        && h.chars().all(|c| c.is_ascii_alphanumeric())
        && h.chars().any(|c| c.is_ascii_digit())
        && h.chars().any(|c| c.is_ascii_alphabetic())
    {
        return true;
    }
    // ALL-CAPS brand short codes stored as the handle (CHASE, AMZN, VERI).
    if (3..=8).contains(&h.len())
        && h.chars().all(|c| c.is_ascii_uppercase())
        && h.chars().any(|c| c.is_ascii_alphabetic())
    {
        return true;
    }
    false
}

fn looks_like_service_title(name: &str) -> bool {
    let n = name.trim();
    if n.is_empty() || n.contains('@') || n.starts_with('+') {
        return false;
    }
    // Single token brand-ish titles without spaces (Chase, Venmo, …).
    (2..=24).contains(&n.len()) && !n.contains(' ') && n.chars().any(|c| c.is_ascii_alphabetic())
}

fn looks_like_otp_or_bank(text: &str) -> bool {
    let lower = text.to_lowercase();
    if OTP_KEYWORDS.iter().any(|k| lower.contains(k)) {
        return true;
    }
    if BANK_KEYWORDS.iter().any(|k| lower.contains(k)) {
        return true;
    }
    false
}

/// Public helper for yank/copy: does this body look like an OTP / 2FA SMS?
pub fn text_looks_like_otp(text: &str) -> bool {
    let lower = text.to_lowercase();
    OTP_KEYWORDS.iter().any(|k| lower.contains(k)) || has_strong_otp_cue(text)
}

/// A message body that is *just* a short numeric/alphanumeric code (no
/// surrounding prose). Used for per-message filtering in thread view.
///
/// "94543" → true, "Your code is 94543" → false (keywords already catch it).
pub fn is_code_only_body(text: &str) -> bool {
    let t = text.trim();
    if t.len() < 3 || t.len() > 16 {
        return false;
    }
    // Pure digit codes 4-10 (most 2FA / bank codes).
    if t.chars().all(|c| c.is_ascii_digit()) {
        return (4..=10).contains(&t.len());
    }
    // Short alphanumeric tokens with a digit inside (ABC123).
    if t.len() <= 12
        && t.chars().all(|c| c.is_ascii_alphanumeric())
        && t.chars().any(|c| c.is_ascii_digit())
        && t.chars().any(|c| c.is_ascii_alphabetic())
    {
        return true;
    }
    false
}

fn has_strong_otp_cue(text: &str) -> bool {
    let lower = text.to_lowercase();
    STRONG_OTP.iter().any(|k| lower.contains(k))
}

fn preview_is_generic_alert(text: &str) -> bool {
    let lower = text.to_lowercase();
    BANK_KEYWORDS.iter().any(|k| lower.contains(k))
}

const OTP_KEYWORDS: &[&str] = &[
    "verification code",
    "auth code",
    "authentication code",
    "one-time",
    "one time",
    "otp",
    "2fa",
    "2-factor",
    "passcode",
    "security code",
    "login code",
    "use code",
    "your code",
    "code is",
    "expires",
    "verification:",
];

const STRONG_OTP: &[&str] = &[
    "verification code",
    "auth code",
    "authentication code",
    "one-time password",
    "one time password",
    "otp",
    "2fa",
    "security code",
    "login code",
];

const BANK_KEYWORDS: &[&str] = &[
    "fraud",
    "declined",
    "posted to your",
    "acct ending",
    "account ending",
    "available balance",
    "card ending",
    "purchase at",
    "was spent",
    "debit card",
];

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::model::{MessagePreview, Participant};

    fn direct(handle: &str, name: &str, preview: Option<&str>) -> Chat {
        Chat {
            guid: format!("any;-;{handle}"),
            kind: ChatKind::Direct,
            name: name.into(),
            group_name: None,
            service: "SMS".into(),
            participants: vec![Participant {
                handle: handle.into(),
                name: None,
            }],
            last_message: preview.map(|t| MessagePreview {
                guid: "m1".into(),
                text: t.into(),
                is_from_me: false,
                sent_ms: 1,
            }),
            last_activity_ms: 1,
            unread_count: 0,
            archived: false,
        }
    }

    #[test]
    fn otp_from_short_code() {
        let c = direct(
            "334455",
            "334455",
            Some("Your verification code is 482913. It expires in 10 minutes."),
        );
        assert!(is_noise_chat(&c, &[]));
        assert!(!chat_passes_filters(&c, "", NoiseFilterMode::Hide, &[]));
        assert!(chat_passes_filters(&c, "", NoiseFilterMode::Only, &[]));
    }

    #[test]
    fn chase_alert_short_brand() {
        let c = direct(
            "CHASE",
            "Chase",
            Some("Fraud alert: did you spend $42.15 at STORE?"),
        );
        assert!(is_noise_chat(&c, &[]));
        let numeric = direct(
            "24273",
            "Chase",
            Some("Fraud alert: did you spend $42.15 at STORE?"),
        );
        assert!(is_noise_chat(&numeric, &[]));
    }

    #[test]
    fn normal_friend_not_noise() {
        let c = direct("+15551234567", "Alex", Some("Want to grab lunch tomorrow?"));
        assert!(!is_noise_chat(&c, &[]));
        assert!(chat_passes_filters(&c, "", NoiseFilterMode::Hide, &[]));
        assert!(!chat_passes_filters(&c, "", NoiseFilterMode::Only, &[]));
        assert!(chat_passes_filters(&c, "", NoiseFilterMode::All, &[]));
    }

    #[test]
    fn group_never_heuristic_noise() {
        let mut c = direct("334455", "334455", Some("Your code is 123456"));
        c.kind = ChatKind::Group;
        assert!(!is_noise_chat(&c, &[]));
        assert!(is_noise_chat(&c, &[c.guid.clone()]));
    }

    #[test]
    fn manual_noise_marks_friend() {
        let c = direct("+15551234567", "Alex", Some("Want to grab lunch tomorrow?"));
        let marks = vec![c.guid.clone()];
        assert!(is_noise_chat(&c, &marks));
        assert!(!chat_passes_filters(&c, "", NoiseFilterMode::Hide, &marks));
        assert!(chat_passes_filters(&c, "", NoiseFilterMode::Only, &marks));
    }

    #[test]
    fn text_filter_stacks() {
        let otp = direct("334455", "334455", Some("code 1111"));
        let friend = direct("+15551234567", "Bob", Some("hi"));
        assert!(chat_passes_filters(
            &friend,
            "bob",
            NoiseFilterMode::Hide,
            &[]
        ));
        assert!(!chat_passes_filters(
            &otp,
            "bob",
            NoiseFilterMode::Hide,
            &[]
        ));
        assert!(chat_passes_filters(&otp, "334", NoiseFilterMode::Only, &[]));
    }

    #[test]
    fn text_filter_matches_preview() {
        let friend = direct("+15551234567", "Alex", Some("Want to grab lunch tomorrow?"));
        assert!(chat_passes_filters(
            &friend,
            "lunch",
            NoiseFilterMode::All,
            &[]
        ));
        assert!(!chat_passes_filters(
            &friend,
            "zzzz-nope",
            NoiseFilterMode::All,
            &[]
        ));
    }

    /// "94543" (all digits, 5 chars) should be detected as a short-code handle.
    #[test]
    fn five_digit_short_code_94543() {
        let c = direct("94543", "94543", None);
        assert!(is_noise_chat(&c, &[]));
        assert!(!chat_passes_filters(&c, "", NoiseFilterMode::Hide, &[]));
        assert!(chat_passes_filters(&c, "", NoiseFilterMode::Only, &[]));
        // Also with + prefix.
        let c2 = direct("+194543", "94543", None);
        assert!(is_noise_chat(&c2, &[]));
    }

    #[test]
    fn code_only_body() {
        // Pure digit codes.
        assert!(is_code_only_body("94543"));
        assert!(is_code_only_body("123456"));
        assert!(is_code_only_body("482913"));
        // Alphanumeric codes.
        assert!(is_code_only_body("ABC123"));
        assert!(is_code_only_body("TX101"));
        // Not code bodies.
        assert!(!is_code_only_body("Your code is 94543"));
        assert!(!is_code_only_body("Hey, here's the code: 123456"));
        assert!(!is_code_only_body("hi"));
        assert!(!is_code_only_body("")); // too short
        assert!(!is_code_only_body("00000000000")); // 11 digits, too long
    }
}
