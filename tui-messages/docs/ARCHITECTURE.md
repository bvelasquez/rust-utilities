# Architecture

How `tmd` and `tm` fit together. Wire format: [PROTOCOL.md](PROTOCOL.md). OpenAPI: [openapi.json](openapi.json).

## Components

```mermaid
flowchart LR
  subgraph mac [Mac host]
    chatdb[(chat.db WAL)]
    ingest[Ingestor]
    cache[(tmd.db cache)]
    elog[(event log)]
    api[HTTP API axum]
    send[Sender worker]
    as[AppleScript Messages]
    chatdb --> ingest
    ingest --> cache
    ingest --> elog
    cache --> api
    elog --> api
    api --> send
    send --> as
    as --> chatdb
  end
  subgraph client [Client machine]
    tmcli[tm CLI / TUI]
    ccache[(local cache)]
    tmcli --> ccache
  end
  api <-->|Bearer token JSON| tmcli
```

| Crate | Role |
|---|---|
| **tm-proto** (`crates/proto`) | Shared types, protocol version, pairing code rules |
| **tm-server** (`tmd`) | Ingest, cache, events, auth, HTTP API, AppleScript send |
| **tm-client** | HTTP client, config, sync helpers |
| **tm-tui** (`tm`) | Ratatui UI, agent CLI, onboarding |

## Data flow (read path)

1. **Ingestor** opens `~/Library/Messages/chat.db` read-only (must see WAL).
2. Watches parent directory + periodic `MAX(ROWID)` poll; decodes `attributedBody` when `text` is null.
3. Maps rows to proto `Chat` / `Message` (GUID ids, `any;…` chat guids on macOS 26).
4. Upserts **SQLite cache** (`tmd.db`) and appends ordered **events** (`chat.upsert`, `message.upsert`, …).
5. **Contacts** map enriches participant display names when AddressBook is readable.
6. Clients **long-poll** `GET /v1/sync`, apply events idempotently, maintain local cache (`tm` TUI or custom).

Server retains at least 7 days or 100,000 events (see `store.rs`).

## Sync, epoch, reset

Clients track `cursor` (last applied `seq`) and `epoch` (generation of server cache).

`GET /v1/sync` returns `reset: true` when the client cannot continue (epoch mismatch, stale cursor, fresh client). The client must drop local chat/message cache, refetch `/v1/chats`, store the new `epoch`, and resume from `next_cursor`.

Events are idempotent upserts; re-applying overlapping events after reset is safe.

## Send path

1. Client `POST /v1/messages` with unique `client_id` → outbox `queued` + `outbox.update` event.
2. **Sender worker** (trait; **AppleScriptSender** in v1) delivers via Messages; `TMD_SENDER=dry-run` swaps a test double.
3. States: `queued` → `sending` → `sent` → `confirmed`, or `failed`.
4. **Reconciliation** matches new `is_from_me` rows in `chat.db` to pending sends (text normalize, per-chat FIFO for duplicate text).
5. Confirmed rows surface as `message.upsert` with `client_id`; clients dedupe pending UI by `client_id` / `guid`.

## Crate responsibilities (server)

| Module | Function |
|---|---|
| `chatdb` | SQLite read, decode, map to proto |
| `ingest` | Watch/poll loop, fingerprint diffs, emit events |
| `cache` | `tmd.db` materialized chats/messages/outbox |
| `events` | Monotonic `seq`, JSON wire events |
| `auth` | `auth.db` pairing codes, hashed tokens, rate limits |
| `api` | axum routes, middleware, long-poll sync |
| `sender` | Outbox dispatch + AppleScript |
| `reconcile` | Match sent messages to DB rows |
| `checks` / `health.json` | Probes for doctor and setup |
| `agent_install` | LaunchAgent plist, stable `~/.local/bin/tmd` |
| `discovery` | Tailscale/LAN bind plan, `tm://` links, mDNS `_tmd._tcp` |

## Design decisions

| Decision | Rationale |
|---|---|
| Own cache + event log | Insulate clients from Apple schema/ROWID changes; stable GUID ids |
| GUID identifiers | Match Messages / AppleScript `chat id` verbatim |
| HTTP long-poll | Simple, curl-friendly, works through Tailscale without extra ports |
| AppleScript behind `Sender` trait | Ships v1 without private IMCore; room for a future backend |
| Stable binary path for TCC | FDA/Automation bind to `~/.local/bin/tmd`, not Cargo `target/` |
| Pairing codes not tokens | Links are shareable; tokens shown once at pair time |

## Failure modes

| Failure | Behavior |
|---|---|
| `chat.db` unreadable (no FDA) | Ingest fails; `health.json` `ingest.ok=false`; API may return `503 unavailable` |
| Automation denied | Sends fail; outbox `failed`; automation probe false |
| Mac sleeps / Messages quit | Ingest pauses; sends may fail until Messages restarts |
| Token revoked | `401`; client must re-pair |
| Epoch bump (cache rebuild) | Clients receive `reset: true` and resnapshot |
| Network partition | Clients retry sync with same cursor (exponential backoff) |
| Identical back-to-back sends | Reconciliation uses per-chat FIFO on `client_id` |

## Health and operations

Daemon writes `~/Library/Application Support/tmd/health.json` every ~5s: PID, listen addresses, ingest stats, automation/contacts probe results. Stale file (>30s) means a hung process — `launchctl kickstart -k gui/$UID/com.tui-messages.tmd`.

Logs: `<data_dir>/tmd.log` (stdout/stderr from LaunchAgent).

## Client architecture

- **Config** at `~/.config/tm/config.toml`; token in file or via `token_cmd` / `TM_TOKEN`.
- **TUI** state machine: `keys.rs` reducer → `Action` → sync/render loop.
- **Agent CLI** uses the same `tm-client` HTTP stack as the TUI.

## Testing hooks

| Env | Effect |
|---|---|
| `TMD_DATA_DIR` | Isolated server state |
| `TMD_CHAT_DB` | Fixture database |
| `TMD_SENDER=dry-run` | No real AppleScript send |
| `make e2e` | `e2e_sync`, `e2e_binaries` integration tests |

## v1 scope boundaries

No attachment bytes, search, or mark-read API (501). Reactions/tapbacks may appear in model but UI does not emphasize them. Attachment-only bodies become `MessageKind::Attachment` with display `[Attachment]` (proto `display_text()`).
