//! Shared text filter for Them / Me fact lists.

/// Case-insensitive match against fact text and optional category.
pub fn fact_matches_query(text: &str, category: Option<&str>, query: &str) -> bool {
    let q = query.trim();
    if q.is_empty() {
        return true;
    }
    let q = q.to_ascii_lowercase();
    if text.to_ascii_lowercase().contains(&q) {
        return true;
    }
    category
        .map(|c| c.to_ascii_lowercase().contains(&q))
        .unwrap_or(false)
}

/// Indices into `items` that match `query` (via text + optional category accessor).
pub fn filter_fact_indices<T>(
    items: &[T],
    query: &str,
    text: impl Fn(&T) -> &str,
    category: impl Fn(&T) -> Option<&str>,
) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| fact_matches_query(text(item), category(item), query))
        .map(|(i, _)| i)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_matches_all() {
        assert!(fact_matches_query("Likes pizza", Some("food"), ""));
        assert!(fact_matches_query("Likes pizza", None, "   "));
    }

    #[test]
    fn matches_text_or_category() {
        assert!(fact_matches_query("Likes pizza", Some("food"), "PIZZA"));
        assert!(fact_matches_query("Likes pizza", Some("food"), "Food"));
        assert!(!fact_matches_query("Likes pizza", Some("food"), "tesla"));
    }
}
