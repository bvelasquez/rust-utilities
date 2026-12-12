//! `tm audit` — local append-only log of agent pending / approve / reject.

use serde_json::json;

use crate::args::AuditArgs;

use super::common::{fail, print_json, print_text, CliError};

pub async fn run(args: &AuditArgs, json: bool) -> anyhow::Result<()> {
    match exec(args) {
        Ok(value) => {
            if json {
                if let Err(err) = print_json(&value) {
                    fail(err.exit, &err.message, true);
                }
            } else if let Err(err) = print_text(&format_text(&value)) {
                fail(err.exit, &err.message, false);
            }
            Ok(())
        }
        Err(err) => fail(err.exit, &err.message, json),
    }
}

fn exec(args: &AuditArgs) -> Result<serde_json::Value, CliError> {
    let limit = args.limit.max(1) as usize;
    let entries = tm_shell::ai::recent_audit(limit);
    Ok(json!({ "entries": entries, "count": entries.len() }))
}

fn format_text(value: &serde_json::Value) -> String {
    let Some(rows) = value.get("entries").and_then(|e| e.as_array()) else {
        return "No audit entries.".into();
    };
    if rows.is_empty() {
        return "No audit entries.".into();
    }
    rows.iter()
        .filter_map(|row| {
            let kind = row.get("kind")?.as_str()?;
            let ts = row.get("ts_ms")?.as_i64()?;
            let preview = row.get("preview").and_then(|p| p.as_str()).unwrap_or("");
            let decision = row
                .get("decision")
                .and_then(|d| d.as_str())
                .unwrap_or("");
            let cid = row
                .get("client_id")
                .and_then(|d| d.as_str())
                .unwrap_or("");
            Some(format!(
                "{ts}\t{kind}\t{decision}\t{cid}\t{preview}"
            ))
        })
        .collect::<Vec<_>>()
        .join("\n")
}