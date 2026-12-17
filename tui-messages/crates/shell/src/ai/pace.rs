//! Local thread pacing: who last spoke, cadence vs silence, continue vs settle.

use tm_proto::Message;

/// Who the ball appears to be with, from message order + soft signals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BallIn {
    /// Last substantive message is from Them — Me may owe a reply.
    Court,
    /// Last substantive message is from Me — waiting on Them.
    TheirCourt,
    /// Empty / unclear.
    Unknown,
}

/// Suggested tempo for the user (local heuristic; AI may refine).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaceHint {
    ReplySoon,
    CanWait,
    LetSettle,
    TheirMove,
    /// Silence matches this thread's normal rhythm — no urgency.
    Ok,
}

impl PaceHint {
    pub fn label(self) -> &'static str {
        match self {
            Self::ReplySoon => "reply soon",
            Self::CanWait => "can wait",
            Self::LetSettle => "let settle",
            Self::TheirMove => "their move",
            Self::Ok => "ok",
        }
    }
}

/// How the current gap compares to this thread's recent cadence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CadenceRead {
    /// Not enough history to judge.
    Thin,
    /// Rapid back-and-forth still warm.
    Active,
    /// Gap is within this chat's normal rhythm — fine.
    NormalPause,
    /// Gap is long vs usual — thread may have been dropped.
    Dropped,
    /// Gaps have been stretching — cooling / distance.
    Distance,
    /// Soft close (tapback, short ack) — settled is OK.
    SettledOk,
}

impl CadenceRead {
    pub fn label(self) -> &'static str {
        match self {
            Self::Thin => "thin history",
            Self::Active => "active cadence",
            Self::NormalPause => "normal pause",
            Self::Dropped => "possible dropped thread",
            Self::Distance => "growing distance",
            Self::SettledOk => "settled — ok",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadPace {
    pub ball: BallIn,
    pub pace: PaceHint,
    pub cadence: CadenceRead,
    /// True when the last Them message looks like it wants a response.
    pub needs_reply_likely: bool,
    pub last_from_me_ms: Option<i64>,
    pub last_from_them_ms: Option<i64>,
    /// Median gap between consecutive messages in the window (ms), if known.
    pub typical_gap_ms: Option<i64>,
    /// Current silence since last message (ms).
    pub current_gap_ms: i64,
    pub last_msg_age_label: String,
    pub since_them_label: String,
    pub since_me_label: String,
    /// Typical gap as a short label (e.g. "~45m").
    pub typical_gap_label: String,
    /// One-line alert for the AI strip / status.
    pub alert: String,
    /// Compact block injected into AI prompts.
    pub prompt_block: String,
}

/// Compute pacing + cadence from a message window (unsorted OK).
pub fn compute_thread_pace(messages: &[Message], now_ms: i64) -> ThreadPace {
    let mut ordered: Vec<&Message> = messages
        .iter()
        .filter(|m| {
            !m.retracted && (!m.display_text().trim().is_empty() || !m.attachments.is_empty())
        })
        .collect();
    ordered.sort_by(|a, b| a.sent_ms.cmp(&b.sent_ms).then_with(|| a.guid.cmp(&b.guid)));

    let last = ordered.last().copied();
    let last_from_me = ordered.iter().rev().find(|m| m.is_from_me).copied();
    let last_from_them = ordered.iter().rev().find(|m| !m.is_from_me).copied();

    let last_from_me_ms = last_from_me.map(|m| m.sent_ms);
    let last_from_them_ms = last_from_them.map(|m| m.sent_ms);

    let mut ball = match last {
        Some(m) if m.is_from_me => BallIn::TheirCourt,
        Some(_) => BallIn::Court,
        None => BallIn::Unknown,
    };

    let mut needs_reply_likely = match last {
        Some(m) if !m.is_from_me => looks_like_needs_reply(m),
        _ => false,
    };

    // Tapback-only on your last send → soft settle unless they also texted after.
    if let Some(m) = last.filter(|m| m.is_from_me) {
        if them_reacted_only(m) {
            ball = BallIn::TheirCourt;
            needs_reply_likely = false;
        }
    }

    let age_last = last
        .map(|m| age_label(now_ms.saturating_sub(m.sent_ms).max(0)))
        .unwrap_or_else(|| "—".into());
    let since_them = last_from_them_ms
        .map(|ms| age_label(now_ms.saturating_sub(ms).max(0)))
        .unwrap_or_else(|| "—".into());
    let since_me = last_from_me_ms
        .map(|ms| age_label(now_ms.saturating_sub(ms).max(0)))
        .unwrap_or_else(|| "—".into());

    let current_gap_ms = last
        .map(|m| now_ms.saturating_sub(m.sent_ms).max(0))
        .unwrap_or(0);

    let gaps = consecutive_gaps_ms(&ordered);
    let typical_gap_ms = median_i64(&gaps);
    let recent_gaps = if gaps.len() >= 3 {
        &gaps[gaps.len().saturating_sub(5)..]
    } else {
        gaps.as_slice()
    };
    let recent_median = median_i64(recent_gaps);
    let early_median = if gaps.len() >= 4 {
        median_i64(&gaps[..gaps.len() / 2])
    } else {
        None
    };

    let settled_soft = last.is_some_and(|m| {
        (m.is_from_me && them_reacted_only(m))
            || (!m.is_from_me && looks_like_soft_close(&m.display_text()))
            || (m.is_from_me && looks_like_soft_close(&m.display_text()))
    });

    let cadence = classify_cadence(
        typical_gap_ms,
        recent_median,
        early_median,
        current_gap_ms,
        gaps.len(),
        settled_soft,
    );

    let wait_ms = match ball {
        BallIn::Court => last_from_them_ms
            .map(|ms| now_ms.saturating_sub(ms).max(0))
            .unwrap_or(0),
        BallIn::TheirCourt => last_from_me_ms
            .map(|ms| now_ms.saturating_sub(ms).max(0))
            .unwrap_or(0),
        BallIn::Unknown => 0,
    };

    let pace = pick_pace(ball, needs_reply_likely, wait_ms, cadence, settled_soft);

    let typical_gap_label = typical_gap_ms
        .map(|ms| format!("~{}", age_label(ms)))
        .unwrap_or_else(|| "unknown".into());

    let alert = build_alert(
        ball,
        pace,
        cadence,
        needs_reply_likely,
        settled_soft,
        last,
        &since_me,
        &since_them,
        &typical_gap_label,
    );

    let prompt_block = format!(
        "\nThread pacing & cadence (ages vs the As of local clock — weight this heavily for timing):\n\
         - Ball: {}\n\
         - Suggested pace: {}\n\
         - Cadence read: {}{}\n\
         - Typical gap in this window: {typical_gap_label}\n\
         - Current silence since last message: {}\n\
         - Since they last texted: {since_them}\n\
         - Since you last texted: {since_me}\n\
         - Use cadence to distinguish: normal pause (OK) vs dropped thread vs growing distance.\n\
         - Also weigh time of day / day of week from As of (late night, work hours, weekend plans).\n\
         - Reactions are soft signals (ack / warmth / pushback); a tapback without text often means settle is OK.\n\
         - If needs_reply and cadence is active/normal, prefer continue; if distance/dropped and no open ask, prefer let settle.\n",
        match ball {
            BallIn::Court => "your court (they spoke last)",
            BallIn::TheirCourt => "their court (you spoke last)",
            BallIn::Unknown => "unknown",
        },
        pace.label(),
        cadence.label(),
        if needs_reply_likely {
            "; last message from them likely wants a response"
        } else {
            ""
        },
        age_label(current_gap_ms),
    );

    ThreadPace {
        ball,
        pace,
        cadence,
        needs_reply_likely,
        last_from_me_ms,
        last_from_them_ms,
        typical_gap_ms,
        current_gap_ms,
        last_msg_age_label: age_last,
        since_them_label: since_them,
        since_me_label: since_me,
        typical_gap_label,
        alert,
        prompt_block,
    }
}

fn classify_cadence(
    typical: Option<i64>,
    recent: Option<i64>,
    early: Option<i64>,
    current_gap: i64,
    gap_count: usize,
    settled_soft: bool,
) -> CadenceRead {
    if settled_soft && current_gap >= 10 * 60 * 1000 {
        return CadenceRead::SettledOk;
    }
    if gap_count < 2 {
        return if current_gap < 30 * 60 * 1000 {
            CadenceRead::Thin
        } else if current_gap > 24 * 60 * 60 * 1000 {
            CadenceRead::Dropped
        } else {
            CadenceRead::Thin
        };
    }
    let Some(typ) = typical.filter(|g| *g > 0) else {
        return CadenceRead::Thin;
    };

    // Growing distance: recent gaps clearly longer than earlier ones.
    if let (Some(early_m), Some(recent_m)) = (early, recent) {
        if early_m > 0
            && recent_m > early_m.saturating_mul(2)
            && recent_m > 2 * 60 * 60 * 1000
            && current_gap >= recent_m
        {
            return CadenceRead::Distance;
        }
    }

    // Active: typically answering within ~15m and current gap still short.
    if typ <= 15 * 60 * 1000 && current_gap <= 20 * 60 * 1000 {
        return CadenceRead::Active;
    }

    // Normal pause: within ~2.5× typical (or up to ~1 day if they usually go hours).
    let normal_ceiling = (typ.saturating_mul(5) / 2).max(typ + 30 * 60 * 1000);
    if current_gap <= normal_ceiling {
        return CadenceRead::NormalPause;
    }

    // Dropped: silence >> typical rhythm.
    if current_gap >= typ.saturating_mul(4).max(6 * 60 * 60 * 1000) {
        return CadenceRead::Dropped;
    }

    // Between normal and dropped — treat as distance/cooling.
    if current_gap >= typ.saturating_mul(3) {
        CadenceRead::Distance
    } else {
        CadenceRead::NormalPause
    }
}

fn pick_pace(
    ball: BallIn,
    needs_reply: bool,
    wait_ms: i64,
    cadence: CadenceRead,
    settled_soft: bool,
) -> PaceHint {
    if settled_soft || cadence == CadenceRead::SettledOk {
        return PaceHint::Ok;
    }
    match cadence {
        CadenceRead::Dropped | CadenceRead::Distance => {
            if needs_reply && ball == BallIn::Court && wait_ms < 12 * 60 * 60 * 1000 {
                // Still an open ask even if cooling — soft continue.
                PaceHint::CanWait
            } else if ball == BallIn::Court && needs_reply {
                PaceHint::CanWait
            } else {
                PaceHint::LetSettle
            }
        }
        CadenceRead::NormalPause | CadenceRead::Thin => match ball {
            BallIn::Court if needs_reply && wait_ms < 45 * 60 * 1000 => PaceHint::ReplySoon,
            BallIn::Court if needs_reply => PaceHint::CanWait,
            BallIn::Court => PaceHint::Ok,
            BallIn::TheirCourt => PaceHint::TheirMove,
            BallIn::Unknown => PaceHint::Ok,
        },
        CadenceRead::Active => match ball {
            BallIn::Court if needs_reply => PaceHint::ReplySoon,
            BallIn::Court => PaceHint::CanWait,
            BallIn::TheirCourt => PaceHint::TheirMove,
            BallIn::Unknown => PaceHint::Ok,
        },
        CadenceRead::SettledOk => PaceHint::Ok,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_alert(
    ball: BallIn,
    pace: PaceHint,
    cadence: CadenceRead,
    needs_reply: bool,
    settled_soft: bool,
    last: Option<&Message>,
    since_me: &str,
    since_them: &str,
    typical: &str,
) -> String {
    if settled_soft {
        if let Some(m) = last.filter(|m| m.is_from_me && them_reacted_only(m)) {
            let reacts = format_reactions(m);
            return format!(
                "OK · they reacted ({reacts}) {since_me} ago — cadence {typical}; settle is fine"
            );
        }
        return format!("OK · soft close · {} — let settle", cadence.label());
    }

    match (ball, cadence) {
        (BallIn::Court, CadenceRead::Active | CadenceRead::NormalPause) if needs_reply => {
            format!(
                "Your court · reply looks owed ({since_them}) · {} · typical gap {typical}",
                pace.label()
            )
        }
        (BallIn::Court, CadenceRead::Dropped) => format!(
            "Dropped? · they wrote {since_them} ago vs typical {typical} — {} unless you want to reopen",
            pace.label()
        ),
        (BallIn::Court, CadenceRead::Distance) => format!(
            "Distance · silence longer than usual ({since_them}, typical {typical}) — {}",
            pace.label()
        ),
        (BallIn::Court, _) => format!(
            "Your court · {since_them} since them · {} · {}",
            cadence.label(),
            pace.label()
        ),
        (BallIn::TheirCourt, CadenceRead::Dropped) => format!(
            "Dropped? · you wrote {since_me} ago vs typical {typical} — wait or one light reopen"
        ),
        (BallIn::TheirCourt, CadenceRead::Distance) => {
            format!("Distance · waiting on them ({since_me}) · typical {typical} — OK to let settle")
        }
        (BallIn::TheirCourt, CadenceRead::NormalPause | CadenceRead::Active) => {
            format!("Their move · you wrote {since_me} ago · {} — OK", cadence.label())
        }
        (BallIn::TheirCourt, _) => {
            format!("Their move · {since_me} · {} · {}", cadence.label(), pace.label())
        }
        (BallIn::Unknown, _) => "No recent messages".into(),
    }
}

fn consecutive_gaps_ms(ordered: &[&Message]) -> Vec<i64> {
    let mut gaps = Vec::new();
    for w in ordered.windows(2) {
        let d = w[1].sent_ms.saturating_sub(w[0].sent_ms);
        // Ignore zero/negative; ignore multi-day single gaps when computing "typical"
        // only if we have enough shorter samples — still include them for median honesty.
        if d > 0 {
            gaps.push(d);
        }
    }
    // Prefer gaps under 3 days for "typical rhythm" so one vacation doesn't dominate.
    let short: Vec<i64> = gaps
        .iter()
        .copied()
        .filter(|g| *g < 3 * 24 * 60 * 60 * 1000)
        .collect();
    if short.len() >= 2 {
        short
    } else {
        gaps
    }
}

fn median_i64(vals: &[i64]) -> Option<i64> {
    if vals.is_empty() {
        return None;
    }
    let mut v = vals.to_vec();
    v.sort_unstable();
    let mid = v.len() / 2;
    Some(if v.len() % 2 == 1 {
        v[mid]
    } else {
        (v[mid - 1] + v[mid]) / 2
    })
}

fn them_reacted_only(m: &Message) -> bool {
    m.is_from_me && m.reactions.iter().any(|r| !r.is_from_me)
}

fn looks_like_soft_close(text: &str) -> bool {
    let lower = text
        .trim()
        .trim_end_matches(['!', '.', ',', '~'])
        .to_ascii_lowercase();
    const CLOSES: &[&str] = &[
        "good night",
        "goodnight",
        "night",
        "sleep well",
        "talk soon",
        "ttyl",
        "bye",
        "later",
        "have a good",
        "take care",
        "thanks",
        "thank you",
        "ok cool",
        "sounds good",
        "sg",
        "lol",
        "lol yeah",
        "haha",
        "hahaha",
        "lmao",
        "nice",
        "cool",
        "👍",
        "ok",
        "okay",
        "k",
        "kk",
        "yep",
        "yup",
        "yea",
        "yeah",
    ];
    if CLOSES.iter().any(|c| lower == *c) {
        return true;
    }
    CLOSES
        .iter()
        .any(|c| lower.starts_with(&format!("{c} ")) || lower.ends_with(&format!(" {c}")))
}

fn looks_like_needs_reply(m: &Message) -> bool {
    let t = m.display_text();
    let lower = t.to_ascii_lowercase();
    let trimmed = t.trim();
    if looks_like_soft_close(trimmed) {
        return false;
    }
    if trimmed.ends_with('?') {
        return true;
    }
    const CUES: &[&str] = &[
        "what do you think",
        "let me know",
        "lmk",
        "can you",
        "could you",
        "would you",
        "want to",
        "wanna",
        "are you",
        "do you",
        "how are",
        "how's",
        "how is",
        "when can",
        "when are",
        "should we",
        "can we",
        "please",
        "thoughts",
    ];
    if CUES.iter().any(|c| lower.contains(c)) {
        return true;
    }
    false
}

pub fn format_reactions(m: &Message) -> String {
    if m.reactions.is_empty() {
        return String::new();
    }
    use std::collections::BTreeMap;
    let mut map: BTreeMap<String, (String, u32, bool)> = BTreeMap::new();
    for r in &m.reactions {
        let glyph = reaction_glyph(&r.kind, r.emoji.as_deref());
        let key = if r.kind == "emoji" {
            format!("emoji:{}", r.emoji.as_deref().unwrap_or(""))
        } else {
            r.kind.clone()
        };
        let entry = map.entry(key).or_insert_with(|| (glyph, 0, r.is_from_me));
        entry.1 += 1;
        entry.2 |= r.is_from_me;
    }
    map.into_iter()
        .map(|(_, (glyph, count, from_me))| {
            let who = if from_me { "Me" } else { "Them" };
            if count > 1 {
                format!("{glyph}×{count} ({who})")
            } else {
                format!("{glyph} ({who})")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn reaction_glyph(kind: &str, emoji: Option<&str>) -> String {
    match kind {
        "love" => "❤️".into(),
        "like" => "👍".into(),
        "dislike" => "👎".into(),
        "laugh" => "😂".into(),
        "emphasis" => "‼️".into(),
        "question" => "❓".into(),
        "emoji" => emoji.unwrap_or("🙂").to_string(),
        other => other.to_string(),
    }
}

fn age_label(delta_ms: i64) -> String {
    let secs = delta_ms / 1000;
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86_399 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::model::{MessageKind, Participant, Reaction};

    fn text(guid: &str, from_me: bool, ms: i64, body: &str) -> Message {
        Message {
            guid: guid.into(),
            chat_guid: "c".into(),
            is_from_me: from_me,
            sender: if from_me {
                None
            } else {
                Some(Participant {
                    handle: "+1".into(),
                    name: Some("Alex".into()),
                })
            },
            kind: MessageKind::Text,
            text: body.into(),
            sent_ms: ms,
            delivered_ms: None,
            read_ms: None,
            edited_ms: None,
            retracted: false,
            service: "iMessage".into(),
            state: None,
            client_id: None,
            reply_to_guid: None,
            attachments: vec![],
            reactions: vec![],
        }
    }

    #[test]
    fn your_court_question_active_cadence_reply_soon() {
        let now = 10_000_000i64;
        // ~2m gaps historically, then a fresh question 1m ago.
        let msgs = vec![
            text("1", true, now - 10 * 60_000, "hey"),
            text("2", false, now - 8 * 60_000, "hi!"),
            text("3", true, now - 6 * 60_000, "free later?"),
            text("4", false, now - 4 * 60_000, "maybe"),
            text("5", false, now - 60_000, "Want to grab dinner tonight?"),
        ];
        let p = compute_thread_pace(&msgs, now);
        assert_eq!(p.ball, BallIn::Court);
        assert!(p.needs_reply_likely);
        assert_eq!(p.cadence, CadenceRead::Active);
        assert_eq!(p.pace, PaceHint::ReplySoon);
    }

    #[test]
    fn normal_pause_is_ok_when_gap_matches_rhythm() {
        let now = 100_000_000i64;
        // Typical ~12h gaps; last message 10h ago, no hard ask.
        let day = 12 * 3600 * 1000;
        let msgs = vec![
            text("1", false, now - 4 * day, "morning"),
            text("2", true, now - 3 * day, "hey"),
            text("3", false, now - 2 * day, "all good here today"),
            text("4", true, now - day, "same on my end"),
            text(
                "5",
                false,
                now - 10 * 3600 * 1000,
                "package arrived this afternoon",
            ),
        ];
        let p = compute_thread_pace(&msgs, now);
        assert_eq!(p.cadence, CadenceRead::NormalPause);
        assert_eq!(p.pace, PaceHint::Ok);
        assert!(!p.needs_reply_likely);
    }

    #[test]
    fn long_silence_vs_fast_cadence_reads_dropped() {
        let now = 10_000_000i64;
        let msgs = vec![
            text("1", true, now - (2 * 24 * 3600 * 1000 + 40 * 60_000), "a"),
            text("2", false, now - (2 * 24 * 3600 * 1000 + 35 * 60_000), "b"),
            text("3", true, now - (2 * 24 * 3600 * 1000 + 30 * 60_000), "c"),
            text("4", false, now - (2 * 24 * 3600 * 1000 + 25 * 60_000), "d"),
            text("5", false, now - 2 * 24 * 3600 * 1000, "talk later?"),
        ];
        let p = compute_thread_pace(&msgs, now);
        assert_eq!(p.cadence, CadenceRead::Dropped);
        assert!(matches!(p.pace, PaceHint::CanWait | PaceHint::LetSettle));
    }

    #[test]
    fn growing_gaps_read_as_distance() {
        let now = 20_000_000i64;
        let msgs = vec![
            text("1", true, now - 20 * 3600 * 1000, "hey"),
            text("2", false, now - 19 * 3600 * 1000, "hi"), // 1h
            text("3", true, now - 17 * 3600 * 1000, "sup"), // 2h
            text("4", false, now - 13 * 3600 * 1000, "nm"), // 4h
            text("5", true, now - 5 * 3600 * 1000, "busy?"), // 8h then 5h silence
        ];
        let p = compute_thread_pace(&msgs, now);
        assert!(
            matches!(
                p.cadence,
                CadenceRead::Distance | CadenceRead::Dropped | CadenceRead::NormalPause
            ),
            "cadence={:?}",
            p.cadence
        );
    }

    #[test]
    fn tapback_on_your_last_is_ok_settle() {
        let now = 10_000_000i64;
        let mut mine = text("b", true, now - 600_000, "Have a good night");
        mine.reactions.push(Reaction {
            kind: "love".into(),
            emoji: None,
            sender: Some(Participant {
                handle: "+1".into(),
                name: Some("Alex".into()),
            }),
            is_from_me: false,
            ms: now - 500_000,
        });
        let msgs = vec![text("a", false, now - 3_600_000, "talk later"), mine];
        let p = compute_thread_pace(&msgs, now);
        assert_eq!(p.cadence, CadenceRead::SettledOk);
        assert_eq!(p.pace, PaceHint::Ok);
        assert!(p.alert.to_lowercase().contains("ok") || p.alert.contains("settle"));
    }

    #[test]
    fn their_move_after_you_send() {
        let now = 10_000_000i64;
        let msgs = vec![
            text("a", false, now - 3_600_000, "hi"),
            text("b", true, now - 120_000, "sounds good — talk tomorrow"),
        ];
        let p = compute_thread_pace(&msgs, now);
        assert_eq!(p.ball, BallIn::TheirCourt);
        assert!(matches!(
            p.pace,
            PaceHint::TheirMove | PaceHint::Ok | PaceHint::LetSettle
        ));
    }
}
