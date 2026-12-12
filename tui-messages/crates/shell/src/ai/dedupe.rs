//! Shared near-duplicate detection + wording preferencing for Me/Them dossiers.

use std::collections::HashSet;

/// True when two fact strings are the same claim with different wording.
pub fn near_duplicate(a: &str, b: &str) -> bool {
    let na = normalize(a);
    let nb = normalize(b);
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    if na == nb {
        return true;
    }

    let (shorter, longer) = if na.len() <= nb.len() {
        (na.as_str(), nb.as_str())
    } else {
        (nb.as_str(), na.as_str())
    };
    // Substantial containment (one is an elaboration of the other).
    if shorter.len() >= 12 && longer.contains(shorter) {
        return true;
    }

    let ta = content_tokens(&na);
    let tb = content_tokens(&nb);
    if ta.is_empty() || tb.is_empty() {
        return false;
    }

    let jac = jaccard(&ta, &tb);
    let (smaller, larger) = if ta.len() <= tb.len() {
        (&ta, &tb)
    } else {
        (&tb, &ta)
    };
    let cover = if smaller.is_empty() {
        0.0
    } else {
        smaller.intersection(larger).count() as f32 / smaller.len() as f32
    };

    let nums_a = extract_numbers(a);
    let nums_b = extract_numbers(b);
    let shared_nums: HashSet<_> = nums_a.intersection(&nums_b).cloned().collect();
    let num_overlap = !shared_nums.is_empty();
    let shared_anchors = ta.intersection(&tb).filter(|t| is_anchor(t)).count();

    // Same dollars / Mbps / years / percents → tolerate more paraphrase.
    if num_overlap && (jac >= 0.40 || cover >= 0.55) {
        return true;
    }
    // Strong lexical overlap.
    if jac >= 0.60 {
        return true;
    }
    // Soft: most of the shorter claim's content words appear.
    if smaller.len() >= 4 && cover >= 0.75 && jac >= 0.45 {
        return true;
    }
    // Distinctive anchor (proper-ish / rare token) plus solid coverage.
    if shared_anchors >= 1 && cover >= 0.55 && jac >= 0.35 {
        return true;
    }
    // Anchor + two other content nouns (e.g. iphone + display + model).
    if shared_anchors >= 1 {
        let secondary = ta
            .intersection(&tb)
            .filter(|t| t.len() >= 5 && !is_anchor(t))
            .count();
        if secondary >= 2 && cover >= 0.45 && jac >= 0.25 {
            return true;
        }
    }
    // Two+ corroborating signals (anchors and/or numbers) — short stubs fold into rich facts.
    let signals = shared_anchors + shared_nums.len();
    if signals >= 2 && cover >= 0.35 && jac >= 0.18 {
        return true;
    }
    // Short stub almost covered by a richer sibling (same person/topic paraphrase).
    if smaller.len() >= 3 && smaller.len() <= 8 && cover >= 0.65 && jac >= 0.28 {
        return true;
    }
    false
}

/// Prefer the richer wording when merging duplicates.
pub fn prefer_wording(existing: &str, incoming: &str) -> String {
    let a = existing.trim();
    let b = incoming.trim();
    if b.is_empty() {
        return a.to_string();
    }
    if a.is_empty() {
        return b.to_string();
    }
    let score = |s: &str| -> (usize, usize, usize) {
        let nums = extract_numbers(s).len();
        let chars = s.chars().count();
        let tokens = content_tokens(&normalize(s)).len();
        (nums, tokens, chars)
    };
    if score(b) > score(a) {
        b.to_string()
    } else {
        a.to_string()
    }
}

pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let c = match c {
            '\u{2018}' | '\u{2019}' | '\u{0060}' | '\u{00B4}' => '\'',
            '\u{201C}' | '\u{201D}' => '"',
            '\u{2013}' | '\u{2014}' | '\u{2212}' => '-',
            '\u{00A0}' => ' ',
            other => other,
        };
        if c.is_alphanumeric() || c == '\'' || c == '"' || c == '$' || c == '%' {
            out.push(c.to_ascii_lowercase());
        } else if c.is_whitespace() || c == '-' || c == '_' || c == '/' {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        }
    }
    let joined = out.split_whitespace().collect::<Vec<_>>().join(" ");
    // Common variant collapses after punctuation stripping.
    joined
        .replace("wi fi", "wifi")
        .replace("lock in", "lockin")
        .replace("class action", "classaction")
        .replace("no cost", "free")
        .replace("at no cost", "free")
        .replace("last used", "lastused")
        .replace("work life", "worklife")
        .replace("from home", "wfh")
        .replace("full time", "fulltime")
        .replace("trade in", "upgrade")
        .replace("trading in", "upgrade")
        .replace("pick up", "pickup")
        .replace("picking up", "pickup")
}

fn content_tokens(normalized: &str) -> HashSet<String> {
    normalized
        .split_whitespace()
        .filter(|t| t.len() > 1 && !STOP.contains(t))
        .map(canonicalize_token)
        .filter(|t| t.len() > 1)
        .collect()
}

fn canonicalize_token(tok: &str) -> String {
    let mut t = tok
        .trim_matches(|c: char| c == '\'' || c == '"')
        .to_string();
    // Possessives / contractions leftovers: deepseek's → deepseek
    if let Some(stripped) = t.strip_suffix("'s") {
        t = stripped.to_string();
    }
    if let Some(stripped) = t.strip_suffix("s'") {
        t = stripped.to_string();
    }
    match t.as_str() {
        // Pronoun / operator aliases — helps Me-dossier paraphrases merge.
        "user" | "you're" | "youre" | "you've" | "youve" | "your" | "you" | "barry" | "users" => {
            "me".into()
        }
        "works" | "worked" | "working" => "work".into(),
        "gets" | "got" | "getting" => "get".into(),
        "uses" | "used" | "using" => "use".into(),
        "suggested" | "suggests" | "proposing" | "proposed" | "propose" | "offering" | "offers"
        | "offer" | "mentioned" | "recommends" | "recommend" | "counterproposal" => {
            "suggest".into()
        }
        "considering" | "considers" | "considered" | "upgrading" | "upgrade" | "upgrades" => {
            "upgrade".into()
        }
        "owns" | "owned" | "owning" | "drives" | "drove" | "driving" => "have".into(),
        "bought" | "buys" | "buying" => "buy".into(),
        "asked" | "asks" | "asking" => "ask".into(),
        "transferred" | "transfers" | "transferring" | "sent" | "received" => "transfer".into(),
        "matched" | "matches" | "matching" | "connected" | "connect" => "match".into(),
        "met" | "meets" | "meeting" => "meet".into(),
        "deciding" | "decides" | "decided" | "decision" => "decide".into(),
        "watching" | "eyeing" | "eye" => "watch".into(),
        "raised" | "hiked" | "hike" | "raise" => "hike".into(),
        "unlocked" => "unlock".into(),
        "configured" | "set" | "setup" | "turned" | "turn" => "setup".into(),
        "tool" | "skill" | "tools" | "skills" => "tool".into(),
        "commitment" | "contract" | "lock" => "contract".into(),
        "believes" | "expects" | "thinks" | "thought" => "expect".into(),
        "owed" | "owe" | "payout" | "pay" | "receive" | "receives" | "receiving" => "pay".into(),
        "lawsuit" | "settlement" => "settlement".into(),
        "withdrawal" | "withdraw" | "withdrew" | "cash" => "cash".into(),
        "alert" | "flagged" | "flag" | "worry" | "concerned" | "misread" => "alert".into(),
        "purchase" | "purchases" | "transaction" | "transactions" => "purchase".into(),
        "saves" | "save" | "defaults" | "default" => "save".into(),
        "shares" | "shared" | "sharing" => "share".into(),
        "struggles" | "struggle" | "challenge" | "challenges" => "struggle".into(),
        "bedroom" => "bedroom".into(),
        "deepseek" | "deep seek" => "deepseek".into(),
        "iphone" | "iphones" => "iphone".into(),
        "remote" | "wfh" => "wfh".into(),
        "researching" | "research" | "comparing" | "compare" | "compared" => "research".into(),
        "pricing" | "price" | "mileage" | "details" => "details".into(),
        "collection" | "collections" => "collection".into(),
        "display" | "displayed" | "displaying" => "display".into(),
        "keeps" | "kept" | "keeping" => "keep".into(),
        "models" | "model" => "model".into(),
        "linkedin" => "linkedin".into(),
        "pending" | "yet" => "pending".into(),
        other => {
            // Light plural fold so anchors match (iphones→ already handled).
            if other.len() > 4 && other.ends_with('s') {
                let stem = &other[..other.len() - 1];
                if ANCHORS.contains(&stem) {
                    return stem.to_string();
                }
            }
            other.to_string()
        }
    }
}

fn is_anchor(t: &str) -> bool {
    if ANCHORS.contains(&t) {
        return true;
    }
    // Long uncommon tokens (handles, product names, tickers).
    t.len() >= 9 && t.chars().any(|c| c.is_ascii_alphabetic())
}

fn extract_numbers(s: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut cur = String::new();
    let push = |cur: &mut String, out: &mut HashSet<String>| {
        if !cur.is_empty() {
            // Normalize money like 700 / 700.0
            let cleaned = cur.trim_matches('.').to_string();
            if !cleaned.is_empty() {
                out.insert(cleaned);
            }
            cur.clear();
        }
    };
    for c in s.chars() {
        if c.is_ascii_digit() || c == '.' {
            cur.push(c);
        } else if c == ',' {
            // skip thousands separators inside numbers
            continue;
        } else {
            push(&mut cur, &mut out);
        }
    }
    push(&mut cur, &mut out);
    out
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f32;
    let union = a.union(b).count() as f32;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
}

const ANCHORS: &[&str] = &[
    "impeccable",
    "deepseek",
    "wifi",
    "extender",
    "paypal",
    "treasury",
    "treasuries",
    "amazon",
    "walmart",
    "iphone",
    "lockin",
    "classaction",
    "settlement",
    "tesla",
    "malloreddus",
    "telegram",
    "whatsapp",
    "son",
    "daughter",
    "debit",
    "worklife",
    "wfh",
    "lastused",
    "linkedin",
    "collection",
];

const STOP: &[&str] = &[
    "a", "an", "the", "and", "or", "to", "of", "in", "on", "for", "with", "his", "her", "their",
    "is", "are", "was", "were", "be", "been", "being", "as", "at", "by", "from", "that", "this",
    "it", "its", "after", "because", "said", "about", "around", "into", "than", "then", "also",
    "just", "not", "no", "yes", "he", "she", "they", "them", "when", "who", "whom", "which",
    "what", "will", "can", "may", "much", "many", "few", "some", "any", "all", "have", "has",
    "had", "do", "does", "did", "so", "if", "but", "up", "out", "off", "over", "under", "again",
    "still", "very", "really", "now", "him", "her", "me", "my", "our", "us", "would", "could",
    "should", "might",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_remote_paraphrases() {
        assert!(near_duplicate(
            "Barry has been 100% remote since around 2020.",
            "Barry works 100% remote and has since around 2020."
        ));
    }

    #[test]
    fn merges_wifi_extender_cluster() {
        assert!(near_duplicate(
            "Jacob used DeepSeek to set up his PC as a Wi-Fi extender; gets ~100 Mbps in his bedroom",
            "Jacob used DeepSeek to turn his PC into a Wi‑Fi extender and now gets 100 Mbps download speeds on his phone in his bedroom."
        ));
        assert!(near_duplicate(
            "Jacob used DeepSeek to set up his PC as a Wi-Fi extender and gets about 100 Mbps download speeds on his phone in his bedroom.",
            "Jacob set up his PC as a Wi-Fi extender (with DeepSeek's help) and gets ~100 Mbps in his bedroom"
        ));
    }

    #[test]
    fn merges_user_you_transfer() {
        assert!(near_duplicate(
            "User transferred $350 to Jacob's checking for food after he said savings were running low",
            "You transferred $350 to Jacob’s checking for food after he said his savings were getting low."
        ));
    }

    #[test]
    fn merges_iphone_suggest_variants() {
        assert!(near_duplicate(
            "User proposed buying an unlocked iPhone 16 Pro (~$700) instead of the carrier lock-in",
            "You suggested an unlocked iPhone 16 Pro for about $700 instead of a long AT&T lock-in."
        ));
        assert!(near_duplicate(
            "User suggested an unlocked iPhone 16 Pro (~$700) instead of the 17e lock-in",
            "User's counterproposal: unlocked iPhone 16 Pro, ~$700"
        ));
    }

    #[test]
    fn merges_impeccable_quotes() {
        assert!(near_duplicate(
            "Jacob uses a UI design skill called \"Impeccable\" for anything UI-related",
            "Jacob uses a UI-design skill called Impeccable for anything UI-related."
        ));
        assert!(near_duplicate(
            "Jacob uses “Impeccable” for UI design work and says he uses it whenever doing anything UI-related.",
            "Jacob uses a tool called Impeccable for UI design work."
        ));
    }

    #[test]
    fn merges_settlement_and_att_offer() {
        assert!(near_duplicate(
            "Jacob received a class-action settlement letter and believes he may be owed about $800 in March.",
            "Jacob expects roughly $800 from a class action lawsuit settlement in March"
        ));
        assert!(near_duplicate(
            "Jacob mentioned a class-action lawsuit that may owe him about $800; details cut off.",
            "Jacob may receive about $800 in March from a class-action settlement; he received a letter and thinks it will go to his existing PayPal connected through DA."
        ));
        assert!(near_duplicate(
            "AT&T is offering him an iPhone 17e at no cost with a 3-year lock-in; paying off the phone breaks the contract",
            "AT&T offer Jacob mentioned: iPhone 17e at no cost with a 3-year lock-in; paying off the phone can end the commitment."
        ));
    }

    #[test]
    fn merges_collection_and_tesla_research() {
        assert!(near_duplicate(
            "The user has the first iPhone model and a collection he wants to display; he enjoys tech/science museums and wants to travel more.",
            "User has kept iPhones since the first model and wants to display the collection to show design evolution."
        ));
        assert!(near_duplicate(
            "The user has the first iPhone model and a collection he wants to display; he enjoys tech/science museums and wants to travel more.",
            "User keeps old iPhone models and wants to display them to show iPhone design evolution."
        ));
        assert!(near_duplicate(
            "User is researching/comparing Tesla purchase details.",
            "You're comparing Tesla pricing/mileage as research for a possible purchase"
        ));
        assert!(near_duplicate(
            "Jacob mentioned a UI design skill listed on his LinkedIn — details not yet shared",
            "User asked Jacob about a UI design skill he mentioned on LinkedIn; details are pending."
        ));
    }

    #[test]
    fn merges_son_and_walmart_stubs() {
        assert!(near_duplicate(
            "Barry has a son he had to pick up mid-call",
            "Barry has a son he occasionally needs to pick up"
        ));
        assert!(near_duplicate(
            "Jacob’s Walmart “big purchase” was a cash withdrawal on his debit card; he flagged it so the user wouldn’t worry.",
            "Jacob did a large cash withdrawal at Walmart on his debit card (~4 days ago)"
        ));
    }

    #[test]
    fn does_not_merge_unrelated() {
        assert!(!near_duplicate(
            "Marcus drives a 2023 Tesla",
            "Marcus bought tequila for a friend"
        ));
        assert!(!near_duplicate(
            "Kari works hybrid in the office",
            "Sophi is CEO of an engineering group"
        ));
        // Shared Amazon token alone should not glue distinct logistics claims.
        assert!(!near_duplicate(
            "Amazon account is shared with Jacob and Ben, who also order on it",
            "Ben and Jacob to use Capital One debit with auto-deposited allowance; Marcus uses own card for Amazon."
        ));
    }

    #[test]
    fn prefer_richer_wording() {
        let kept = prefer_wording(
            "Jacob has an iPhone 13",
            "Jacob Velasquez has an iPhone 13 and is an AT&T customer considering a 17e deal",
        );
        assert!(kept.contains("AT&T"));
    }
}
