//! Human-readable PASS/FAIL lines.

use super::list::{CheckItem, CheckStatus};

pub fn print_check(item: &CheckItem) {
    let tag = match item.status {
        CheckStatus::Pass => "PASS",
        CheckStatus::Fail => "FAIL",
        CheckStatus::Warn => "WARN",
        CheckStatus::Waiting => "WAITING",
    };
    println!("{tag}  {} — {}", item.name, item.detail);
    if let Some(fix) = &item.fix {
        if item.status != CheckStatus::Pass {
            println!("      Fix: {fix}");
        }
    }
}

#[allow(dead_code)]
pub fn render_check_line(item: &CheckItem) -> String {
    let tag = match item.status {
        CheckStatus::Pass => "PASS",
        CheckStatus::Fail => "FAIL",
        CheckStatus::Warn => "WARN",
        CheckStatus::Waiting => "WAITING",
    };
    format!("{tag}  {} — {}", item.name, item.detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_includes_tag() {
        let item = CheckItem {
            name: "Test".into(),
            status: CheckStatus::Pass,
            detail: "ok".into(),
            fix: None,
        };
        assert!(render_check_line(&item).starts_with("PASS"));
    }
}
