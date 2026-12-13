//! Normalize phone numbers and emails so contact marks match chat handles.

/// Normalize a phone number: keep a leading '+' and digits. US 10-digit → +1…
pub fn normalize_phone(raw: &str) -> Option<String> {
    let plus = raw.trim_start().starts_with('+');
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 7 {
        return None;
    }
    Some(match (plus, digits.len(), digits.starts_with('1')) {
        (true, _, _) => format!("+{digits}"),
        (false, 10, _) => format!("+1{digits}"),
        (false, 11, true) => format!("+{digits}"),
        _ => format!("+{digits}"),
    })
}

/// Normalize a Messages handle (phone or email) to the mark key.
pub fn normalize_handle(id: &str) -> Option<String> {
    if id.contains('@') {
        let email = id.trim().to_lowercase();
        if email.is_empty() || email.contains('\0') {
            None
        } else {
            Some(email)
        }
    } else {
        normalize_phone(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phones_and_emails() {
        assert_eq!(
            normalize_phone("(555) 123-4567").as_deref(),
            Some("+15551234567")
        );
        assert_eq!(
            normalize_phone("1 555 123 4567").as_deref(),
            Some("+15551234567")
        );
        assert_eq!(
            normalize_phone("+44 20 7946 0958").as_deref(),
            Some("+442079460958")
        );
        assert_eq!(normalize_phone("12345"), None);
        assert_eq!(
            normalize_handle("Foo@Bar.COM").as_deref(),
            Some("foo@bar.com")
        );
    }
}
