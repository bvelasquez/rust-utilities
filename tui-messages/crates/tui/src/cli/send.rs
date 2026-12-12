//! `tm send` — post a message and optionally wait for the outbox.

use std::io::{IsTerminal, Read};
use std::time::Duration;

use tm_client::Client;
use tm_proto::{OutboxItem, OutboxState, SendRequest};

use crate::args::SendArgs;

use super::common::{
    connect, fail, fetch_all_chats, message_text, new_client_id, print_json, print_text,
    resolve_chat, CliError,
};

/// Poll / retry timings. Tests shrink these; `run` uses [`SendOpts::default`].
#[derive(Debug, Clone)]
pub(crate) struct SendOpts {
    pub poll_interval: Duration,
    pub poll_timeout: Duration,
    pub retry_delay: Duration,
    pub max_attempts: u32,
}

impl Default for SendOpts {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_millis(300),
            poll_timeout: Duration::from_secs(20),
            retry_delay: Duration::from_millis(500),
            max_attempts: 3,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SendOutcome {
    pub item: OutboxItem,
    /// Set when Messages accepted the send but it was not confirmed in time.
    pub note: Option<String>,
}

pub async fn run(args: &SendArgs, json: bool) -> anyhow::Result<()> {
    match perform(args, SendOpts::default()).await {
        Ok(outcome) => {
            if let Err(err) = render(&outcome, json) {
                fail(err.exit, &err.message, json);
            }
            Ok(())
        }
        Err(err) => fail(err.exit, &err.message, json),
    }
}

pub(crate) async fn perform(args: &SendArgs, opts: SendOpts) -> Result<SendOutcome, CliError> {
    let stdin_is_tty = std::io::stdin().is_terminal();
    let stdin_text = if args.text.is_none() && !stdin_is_tty {
        read_stdin()?
    } else {
        String::new()
    };
    let text = message_text(args.text.as_deref(), stdin_is_tty, &stdin_text)?;
    if args.chat.is_some() == args.to.is_some() {
        return Err(CliError::error("set exactly one of --chat or --to"));
    }

    let (client, _) = connect()?;
    let (chat_guid, to) = if let Some(reference) = &args.chat {
        let chats = fetch_all_chats(&client).await?;
        let chat = resolve_chat(&chats, reference)?;
        (Some(chat.guid.clone()), None)
    } else {
        (None, args.to.clone())
    };

    let request = SendRequest {
        client_id: new_client_id(),
        chat_guid,
        to,
        text,
        attachment_id: None,
        require_approval: args.pending,
    };
    if let Err(err) = request.validate() {
        return Err(CliError::error(err.error.message));
    }

    let posted = post_with_retries(&client, &request, &opts).await?;
    if args.pending {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let preview = request.text.chars().take(80).collect();
        let _ = tm_shell::ai::append_audit(&tm_shell::ai::AuditEntry {
            ts_ms: ts,
            kind: "agent_pending".into(),
            device_id: None,
            chat_guid: request.chat_guid.clone(),
            client_id: Some(request.client_id.clone()),
            preview,
            decision: Some("queued".into()),
        });
    }
    if args.no_wait {
        return Ok(SendOutcome {
            item: posted,
            note: None,
        });
    }
    wait_for_outbox(&client, posted, &opts).await
}

fn read_stdin() -> Result<String, CliError> {
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .map_err(|err| CliError::error(format!("read stdin: {err}")))?;
    Ok(buf)
}

async fn post_with_retries(
    client: &Client,
    request: &SendRequest,
    opts: &SendOpts,
) -> Result<OutboxItem, CliError> {
    let attempts = opts.max_attempts.max(1);
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        match client.send(request).await {
            Ok(item) => return Ok(item),
            Err(err) if err.is_retryable() && attempt < attempts => {
                tokio::time::sleep(opts.retry_delay).await;
            }
            Err(err) => return Err(super::common::from_client(err)),
        }
    }
}

async fn wait_for_outbox(
    client: &Client,
    initial: OutboxItem,
    opts: &SendOpts,
) -> Result<SendOutcome, CliError> {
    let started = tokio::time::Instant::now();
    let mut current = initial;
    loop {
        if let Some(outcome) = classify(&current, started, opts) {
            return outcome;
        }
        tokio::time::sleep(opts.poll_interval).await;
        match client.outbox(&current.client_id).await {
            Ok(Some(item)) => current = item,
            Ok(None) => {}
            Err(err) if err.is_retryable() => {}
            Err(err) => return Err(super::common::from_client(err)),
        }
    }
}

fn classify(
    item: &OutboxItem,
    started: tokio::time::Instant,
    opts: &SendOpts,
) -> Option<Result<SendOutcome, CliError>> {
    let timed_out = started.elapsed() >= opts.poll_timeout;
    match item.state {
        OutboxState::Confirmed => Some(Ok(SendOutcome {
            item: item.clone(),
            note: None,
        })),
        OutboxState::Failed => {
            let message = item
                .error
                .clone()
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| "send failed".to_string());
            Some(Err(CliError::send_failed(message)))
        }
        OutboxState::AgentPending => Some(Ok(SendOutcome {
            item: item.clone(),
            note: Some(
                "awaiting human approval; Approve in tm / tm-gui (or POST /v1/agent/pending/{client_id}/approve)"
                    .to_string(),
            ),
        })),
        OutboxState::Sent if timed_out => Some(Ok(SendOutcome {
            item: item.clone(),
            note: Some("accepted by Messages, not yet confirmed".to_string()),
        })),
        _ if timed_out => Some(Err(CliError::timeout(format!(
            "timed out after {} waiting for delivery; it may still be delivered (client_id={})",
            format_duration(opts.poll_timeout),
            item.client_id
        )))),
        _ => None,
    }
}

fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis >= 1000 && millis.is_multiple_of(1000) {
        format!("{}s", millis / 1000)
    } else {
        format!("{millis}ms")
    }
}

fn render(outcome: &SendOutcome, json: bool) -> Result<(), CliError> {
    if json {
        print_json(&outcome.item)?;
        if let Some(note) = &outcome.note {
            eprintln!("{note}");
        }
        Ok(())
    } else {
        print_text(&format_send_text(outcome))
    }
}

pub(crate) fn format_send_text(outcome: &SendOutcome) -> String {
    let mut lines = vec![format!(
        "{} client_id={}",
        state_name(outcome.item.state),
        outcome.item.client_id
    )];
    if let Some(guid) = &outcome.item.message_guid {
        lines.push(format!("message_guid={guid}"));
    }
    if let Some(note) = &outcome.note {
        lines.push(note.clone());
    }
    lines.join("\n")
}

fn state_name(state: OutboxState) -> &'static str {
    match state {
        OutboxState::Queued => "queued",
        OutboxState::Sending => "sending",
        OutboxState::Sent => "sent",
        OutboxState::Confirmed => "confirmed",
        OutboxState::Failed => "failed",
        OutboxState::AgentPending => "agent_pending",
    }
}
