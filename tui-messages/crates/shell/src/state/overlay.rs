use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;
use tm_proto::Chat;

use crate::viewmodel::{PickerItem, PickerView};

pub fn quick_switcher_results(chats: &[Chat], query: &str, limit: usize) -> PickerView {
    let matcher = SkimMatcherV2::default();
    let mut scored: Vec<(i64, PickerItem)> = Vec::new();
    for chat in chats {
        let haystack = format!(
            "{} {}",
            chat.name,
            chat.participants
                .iter()
                .map(|p| p.label())
                .collect::<Vec<_>>()
                .join(" ")
        );
        let score = if query.trim().is_empty() {
            Some(0)
        } else {
            matcher.fuzzy_match(&haystack, query)
        };
        if let Some(s) = score {
            let item = PickerItem {
                title: chat.name.clone(),
                subtitle: chat.guid.clone(),
                chat_guid: Some(chat.guid.clone()),
                handle: None,
            };
            scored.push((s, item));
        }
    }
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    let results: Vec<_> = scored.into_iter().take(limit).map(|(_, i)| i).collect();
    PickerView {
        query: query.to_string(),
        results,
        selected: 0,
    }
}

pub fn new_message_suggestions(chats: &[Chat], input: &str) -> Vec<PickerItem> {
    let trimmed = input.trim();
    let mut out = Vec::new();
    let picker = quick_switcher_results(chats, input, 8);
    out.extend(picker.results);

    if looks_like_handle(trimmed) {
        let exists = out
            .iter()
            .any(|i| i.handle.as_deref() == Some(trimmed) || i.title.eq_ignore_ascii_case(trimmed));
        if !exists {
            out.push(PickerItem {
                title: format!("Message {trimmed}"),
                subtitle: "new conversation".into(),
                chat_guid: None,
                handle: Some(trimmed.to_string()),
            });
        }
    }
    out
}

fn looks_like_handle(s: &str) -> bool {
    if s.contains('@') && s.contains('.') {
        return true;
    }
    let digits: usize = s.chars().filter(|c| c.is_ascii_digit()).count();
    digits >= 7
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::model::ChatKind;

    fn chat(name: &str) -> Chat {
        Chat {
            guid: format!("g-{name}"),
            kind: ChatKind::Direct,
            name: name.into(),
            group_name: None,
            service: "iMessage".into(),
            participants: vec![],
            last_message: None,
            last_activity_ms: 0,
            unread_count: 0,
            archived: false,
        }
    }

    #[test]
    fn fuzzy_ranking_prefers_closer_match() {
        let chats = vec![chat("Alex Martin"), chat("Bob Jones")];
        let view = quick_switcher_results(&chats, "alex", 10);
        assert!(!view.results.is_empty());
        assert!(view.results[0].title.to_lowercase().contains("alex"));
    }
}
