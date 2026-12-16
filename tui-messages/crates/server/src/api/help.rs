//! `GET /v1/help` — public JSON cookbook for agents.
//!
//! The body is static. It never includes a live token, pairing code, or
//! anything read from config.

use axum::Json;
use serde::Serialize;

/// Placeholder shown in docs. Not a credential.
const TOKEN_PLACEHOLDER: &str = "tm_…";

#[derive(Debug, Clone, Serialize)]
pub struct HelpDocument {
    pub title: String,
    pub auth: HelpAuth,
    pub prefer: String,
    pub cli: HelpCli,
    pub http: Vec<HelpEndpoint>,
    pub workflows: HelpWorkflows,
    pub safety: HelpSafety,
    pub exit_codes: Vec<HelpExitCode>,
    pub openapi: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HelpAuth {
    /// Header agents should send. The token value is a placeholder.
    pub header: String,
    pub config_path: String,
    pub env: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HelpCli {
    pub binary: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HelpEndpoint {
    pub method: String,
    pub path: String,
    pub summary: String,
    /// Shell example. Uses `$TM_SERVER` and `$TM_TOKEN`, never a real secret.
    pub example: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HelpWorkflows {
    pub answer_question_about_a_thread: HelpWorkflow,
    pub send: HelpWorkflow,
}

#[derive(Debug, Clone, Serialize)]
pub struct HelpWorkflow {
    pub summary: String,
    pub careful: bool,
    pub steps: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HelpSafety {
    pub never_print_token: bool,
    pub prefer_not_silent_send: bool,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HelpExitCode {
    pub code: u8,
    pub name: String,
    pub meaning: String,
}

pub fn document() -> HelpDocument {
    HelpDocument {
        title: "tui-messages agent cookbook".into(),
        auth: HelpAuth {
            header: format!("Authorization: Bearer {TOKEN_PLACEHOLDER}"),
            config_path: "~/.config/tm/config.toml".into(),
            env: vec![
                "TM_SERVER".into(),
                "TM_TOKEN".into(),
                "TM_CONFIG_DIR".into(),
                "TM_DATA_DIR".into(),
            ],
        },
        prefer: "cli".into(),
        cli: HelpCli {
            binary: "tm".into(),
            note: "Prefer `tm … --json` over hand-written HTTP. `tm capabilities --json` lists commands, exit codes, and env vars. HTTP below is the fallback when the CLI is not installed.".into(),
        },
        http: endpoints(),
        workflows: HelpWorkflows {
            answer_question_about_a_thread: HelpWorkflow {
                summary: "Read a thread and answer from those messages. Do not send.".into(),
                careful: false,
                steps: vec![
                    "tm chats --json".into(),
                    "tm history <chat> --limit 50 --json".into(),
                    "Answer only from the returned messages. Do not call send.".into(),
                ],
            },
            send: HelpWorkflow {
                summary: "Send only after the user confirms the recipient and the exact text. Agents should queue for approval instead of sending silently.".into(),
                careful: true,
                steps: vec![
                    "Confirm the chat (or phone/email) and the exact message text with the user.".into(),
                    "Prefer tm send --pending --chat <chat> -- \"text\" so a human Approves in tm / tm-gui (Shift+A) before delivery.".into(),
                    "Immediate send needs a full_trust device (or scopes including send): tm send --chat <chat> -- \"text\".".into(),
                    "A new 1:1 with no chat yet: tm send --to <handle> -- \"text\" (same trust rules).".into(),
                    "Read the outbox state on stdout. agent_pending is success for --pending; wait for human Approve.".into(),
                    "Exit 5 means the send failed. Exit 6 means a direct send was not confirmed before the wait elapsed.".into(),
                ],
            },
        },
        safety: HelpSafety {
            never_print_token: true,
            prefer_not_silent_send: true,
            notes: vec![
                "Never print, log, or echo the bearer token, TM_TOKEN, or the token field from config.".into(),
                "Do not send a message unless the user explicitly asked to send that text to that recipient.".into(),
                "Prefer tm send --pending (or require_approval) so nothing hits Messages.app until Approve.".into(),
                "Default pairing is agent scopes (read, search, send_pending). full_trust:true is for personal devices only.".into(),
                "POST /v1/chats/{guid}/read is not implemented (501). Do not mark chats read.".into(),
                "Reactions cannot be sent.".into(),
            ],
        },
        exit_codes: vec![
            HelpExitCode { code: 0, name: "ok".into(), meaning: "success".into() },
            HelpExitCode { code: 1, name: "error".into(), meaning: "generic or server error".into() },
            HelpExitCode {
                code: 2,
                name: "not_configured".into(),
                meaning: "not configured or unauthorized; run tm connect".into(),
            },
            HelpExitCode {
                code: 3,
                name: "ambiguous".into(),
                meaning: "chat reference matched more than one chat".into(),
            },
            HelpExitCode {
                code: 4,
                name: "not_found".into(),
                meaning: "chat reference matched nothing".into(),
            },
            HelpExitCode {
                code: 5,
                name: "send_failed".into(),
                meaning: "outbox reached failed".into(),
            },
            HelpExitCode {
                code: 6,
                name: "timeout".into(),
                meaning: "send was not confirmed or failed before the wait elapsed".into(),
            },
        ],
        openapi: "/v1/openapi.json".into(),
    }
}

fn endpoints() -> Vec<HelpEndpoint> {
    vec![
        HelpEndpoint {
            method: "GET".into(),
            path: "/v1/capabilities".into(),
            summary: "Public feature flags. A valid bearer token adds scopes, limits, and the CLI hint.".into(),
            example: "curl -sS \"$TM_SERVER/v1/capabilities\" -H \"Authorization: Bearer $TM_TOKEN\"".into(),
        },
        HelpEndpoint {
            method: "GET".into(),
            path: "/v1/help".into(),
            summary: "This cookbook. No token required.".into(),
            example: "curl -sS \"$TM_SERVER/v1/help\"".into(),
        },
        HelpEndpoint {
            method: "GET".into(),
            path: "/v1/info".into(),
            summary: "Server name, protocol, and pairing_open. A valid token also returns epoch, head, and ingest/send health.".into(),
            example: "curl -sS \"$TM_SERVER/v1/info\"".into(),
        },
        HelpEndpoint {
            method: "POST".into(),
            path: "/v1/pair".into(),
            summary: "Exchange a one-time pairing code for a device token. Store the token; do not print it.".into(),
            example: "curl -sS -X POST \"$TM_SERVER/v1/pair\" -H 'Content-Type: application/json' -d '{\"code\":\"XXXX-XXXX\",\"device_name\":\"agent\",\"full_trust\":false}'".into(),
        },
        HelpEndpoint {
            method: "GET".into(),
            path: "/v1/chats".into(),
            summary: "List chats, newest activity first.".into(),
            example: "curl -sS \"$TM_SERVER/v1/chats?limit=50\" -H \"Authorization: Bearer $TM_TOKEN\"".into(),
        },
        HelpEndpoint {
            method: "GET".into(),
            path: "/v1/chats/{guid}/messages".into(),
            summary: "Chronological history for one chat. Percent-encode the GUID.".into(),
            example: "curl -sS \"$TM_SERVER/v1/chats/any%3B-%3B%2B15551234567/messages?limit=50\" -H \"Authorization: Bearer $TM_TOKEN\"".into(),
        },
        HelpEndpoint {
            method: "GET".into(),
            path: "/v1/search".into(),
            summary: "Search message text across chats. limit is 1..=100 (default 50).".into(),
            example: "curl -sS -G \"$TM_SERVER/v1/search\" --data-urlencode \"q=dinner\" --data-urlencode \"limit=20\" -H \"Authorization: Bearer $TM_TOKEN\"".into(),
        },
        HelpEndpoint {
            method: "GET".into(),
            path: "/v1/marks".into(),
            summary: "List spam and blocked contact handles. Prefer `tm marks list`.".into(),
            example: "curl -sS \"$TM_SERVER/v1/marks\" -H \"Authorization: Bearer $TM_TOKEN\"".into(),
        },
        HelpEndpoint {
            method: "PUT".into(),
            path: "/v1/marks".into(),
            summary: "Set a contact to spam or blocked, or clear it. Full-trust scope `marks` only. Does not block the sender in Messages.".into(),
            example: "curl -sS -X PUT \"$TM_SERVER/v1/marks\" -H \"Authorization: Bearer $TM_TOKEN\" -H \"Content-Type: application/json\" -d '{\"handle\":\"+15551234567\",\"status\":\"spam\"}'".into(),
        },
        HelpEndpoint {
            method: "GET".into(),
            path: "/v1/sync".into(),
            summary: "Cursor event feed. wait long-polls up to 60 seconds.".into(),
            example: "curl -sS \"$TM_SERVER/v1/sync?cursor=0&wait=25\" -H \"Authorization: Bearer $TM_TOKEN\"".into(),
        },
        HelpEndpoint {
            method: "POST".into(),
            path: "/v1/messages".into(),
            summary: "Send text or a staged attachment. Idempotent on client_id. Exactly one of chat_guid or to. Set require_approval true to queue for a human.".into(),
            example: "curl -sS -X POST \"$TM_SERVER/v1/messages\" -H \"Authorization: Bearer $TM_TOKEN\" -H \"Content-Type: application/json\" -d '{\"client_id\":\"CLIENT_ID\",\"chat_guid\":\"CHAT_GUID\",\"text\":\"hi\",\"require_approval\":true}'".into(),
        },
        HelpEndpoint {
            method: "GET".into(),
            path: "/v1/agent/pending".into(),
            summary: "List sends waiting for human approval.".into(),
            example: "curl -sS \"$TM_SERVER/v1/agent/pending\" -H \"Authorization: Bearer $TM_TOKEN\"".into(),
        },
        HelpEndpoint {
            method: "POST".into(),
            path: "/v1/agent/pending/{client_id}/approve".into(),
            summary: "Approve a pending send (moves it to queued). A human should do this.".into(),
            example: "curl -sS -X POST \"$TM_SERVER/v1/agent/pending/CLIENT_ID/approve\" -H \"Authorization: Bearer $TM_TOKEN\"".into(),
        },
        HelpEndpoint {
            method: "POST".into(),
            path: "/v1/agent/pending/{client_id}/reject".into(),
            summary: "Reject a pending send.".into(),
            example: "curl -sS -X POST \"$TM_SERVER/v1/agent/pending/CLIENT_ID/reject\" -H \"Authorization: Bearer $TM_TOKEN\"".into(),
        },
        HelpEndpoint {
            method: "POST".into(),
            path: "/v1/attachments".into(),
            summary: "Stage a file (max 25 MiB). Send it with POST /v1/messages and attachment_id. Optional X-Filename.".into(),
            example: "curl -sS -X POST \"$TM_SERVER/v1/attachments\" -H \"Authorization: Bearer $TM_TOKEN\" -H \"X-Filename: note.txt\" --data-binary @note.txt".into(),
        },
        HelpEndpoint {
            method: "GET".into(),
            path: "/v1/attachments/{id}".into(),
            summary: "Download an attachment. Optional query message=<guid> if the id is stale.".into(),
            example: "curl -sS \"$TM_SERVER/v1/attachments/ATTACHMENT_ID\" -H \"Authorization: Bearer $TM_TOKEN\" -o attachment.bin".into(),
        },
        HelpEndpoint {
            method: "GET".into(),
            path: "/v1/outbox/{client_id}".into(),
            summary: "Outbox row for a send, or 404.".into(),
            example: "curl -sS \"$TM_SERVER/v1/outbox/CLIENT_ID\" -H \"Authorization: Bearer $TM_TOKEN\"".into(),
        },
        HelpEndpoint {
            method: "GET".into(),
            path: "/v1/openapi.json".into(),
            summary: "OpenAPI 3.1 document for this server.".into(),
            example: "curl -sS \"$TM_SERVER/v1/openapi.json\"".into(),
        },
    ]
}

pub async fn get_help() -> Json<HelpDocument> {
    Json(document())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookbook_has_no_secret_and_names_workflows() {
        let doc = document();
        let raw = serde_json::to_string(&doc).unwrap();
        assert!(raw.contains("tm_…"), "{raw}");
        assert!(
            !raw.contains("tm_0123"),
            "placeholder must not look like a real token"
        );
        assert_eq!(doc.prefer, "cli");
        assert!(doc.safety.never_print_token);
        assert!(doc.safety.prefer_not_silent_send);
        assert!(doc.workflows.send.careful);
        assert!(!doc.workflows.answer_question_about_a_thread.careful);
        assert_eq!(doc.openapi, "/v1/openapi.json");
        assert!(doc.http.iter().any(|e| e.path == "/v1/capabilities"));
        assert!(doc.http.iter().any(|e| e.path == "/v1/search"));
        for ep in &doc.http {
            assert!(
                ep.example.contains("$TM_SERVER"),
                "{} missing $TM_SERVER",
                ep.path
            );
            if ep.example.contains("Authorization") {
                assert!(
                    ep.example.contains("$TM_TOKEN"),
                    "{} must use $TM_TOKEN",
                    ep.path
                );
            }
        }
    }
}
