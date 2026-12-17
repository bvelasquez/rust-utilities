# tui-messages

<p align="center">
  <img src="docs/images/tm-icon.png" alt="tui-messages" width="128" height="128" />
</p>

<p align="center">
  <strong>iMessage on every machine you own — terminal, desktop, agents.</strong><br/>
  Self-hosted. Tailscale. Your Mac stays the source of truth.
</p>

<p align="center">
  <img src="docs/images/tui-messages-hero.jpg" alt="tui-messages terminal UI" width="100%" />
</p>

Mac keeps Messages signed in. Everything else — Linux laptop, second Mac, remote shell, coding agent — talks to it over your private network. No iCloud web scrapers. No third-party cloud holding your threads. A small daemon on the Mac; a fast client wherever you work.

| Surface | What you get |
|---|---|
| **`tm`** | Full-screen ratatui client + agent-friendly CLI (`--json`) |
| **`tm-gui`** | Desktop UI, same sync brain, richer media |
| **`tmd`** | Mac daemon — reads `chat.db`, sends via Messages.app, pairs devices once |

---

## Why it hits

- **Actually remote** — read history, reactions, and attachments; send text and files as if you were at the Mac.
- **Needs You** — open-loop radar with kind chips, age window, and snooze/ignore (saved in config). Chat-list glyphs (`!` waiting, `…` promised, `~` cold) match the same filters.
- **Tone that sounds like you** — mines *your* typed sends into a local voice profile (backfill from cache; editable in GUI). AI chips and drafts follow it.
- **Agents with a seatbelt** — `tm … --json` or HTTP; discover via `/v1/help`. Default agent pairing can only queue sends for **Approve** in `tm` / `tm-gui` — nothing silent to Messages.app.
- **Noise & favorites** — pin what matters; hide OTP/bank heuristics *and* chats you mark as noise yourself.
- **Ready Replies** — favorites that put the ball in your court get staged drafts you can cycle and send with one key.
- **Saved / pins / todos / reminders** — client-local marks on messages (recall, checklist, time nudges) without waiting on Apple schemas.
- **Send later** — schedule on the Mac outbox (`Later ▾` / `tm send --at`); **soft-quote reply** when you answer a bubble (true iMessage thread reply is not available via AppleScript).

Message bodies stay on your Mac. Tailscale (WireGuard) is the recommended transport.

---

## Design & architecture

This section is the map of the system. Wire details live in [docs/PROTOCOL.md](docs/PROTOCOL.md); deeper module notes in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md); product intent in [PRODUCT.md](PRODUCT.md); UI tokens in [DESIGN.md](DESIGN.md).

### Big picture

The Mac is the **source of truth**. `tmd` reads Apple’s `chat.db` and sends through Messages.app. Clients never talk to iCloud; they sync a private HTTP API over Tailscale (or loopback).

```mermaid
flowchart TB
  subgraph mac [Mac — source of truth]
    MessagesApp[Messages.app]
    chatdb[(chat.db WAL)]
    tmd[tmd daemon]
    tmddb[(tmd.db + event log)]
    MessagesApp --- chatdb
    chatdb -->|read-only ingest| tmd
    tmd --> tmddb
    tmd -->|AppleScript send| MessagesApp
  end
  subgraph net [Private network]
    TS[Tailscale / loopback :7878]
  end
  subgraph clients [Client machines]
    shell[tm-shell shared brain]
    tm[tm TUI + CLI]
    gui[tm-gui]
    cdb[("~/.local/share/tm/{server}.db")]
    annot[("saves / todos / reminders JSON")]
    tm --> shell
    gui --> shell
    shell --> cdb
    shell --> annot
  end
  tmd <-->|Bearer JSON long-poll| TS
  TS <--> shell
```

| Process | Runs on | Job |
|---|---|---|
| **`tmd`** | Mac | Ingest `chat.db`, cache, auth, HTTP API, outbox → AppleScript |
| **`tm`** | Anywhere | Ratatui UI + agent CLI (`--json`) |
| **`tm-gui`** | Desktop | Same shell state; richer media and menus |
| **`tm-shell`** | Library | Shared view-models, Actions, AI, noise, Needs You, annotations |

### Crate map

```mermaid
flowchart LR
  proto[tm-proto]
  server[tm-server / tmd]
  client[tm-client]
  shell[tm-shell]
  tui[tm-tui / tm]
  gui[tm-gui]
  proto --> server
  proto --> client
  client --> shell
  shell --> tui
  shell --> gui
```

| Crate | Responsibility |
|---|---|
| **tm-proto** | Wire types, events, capabilities, pairing rules |
| **tm-server** | Ingest, `tmd.db`, event log, auth, axum API, sender worker |
| **tm-client** | HTTP, config, local sync cache, outbox POST |
| **tm-shell** | UI state machine shared by TUI and GUI |
| **tm-tui** / **tm-gui** | Presentation only — dispatch `Action`, render `ViewModel` |

**Invariant:** new product behavior lands in **tm-shell** (and proto/server when the Mac must know). TUI and GUI stay thin.

### Where data lives

| Data | Location | Synced? |
|---|---|---|
| Message bodies, reactions, attachments metadata | Mac `chat.db` → `tmd.db` → client `{server_id}.db` | Yes — via `/v1/sync` events |
| Device tokens, pairing | Mac `auth.db` | No (per device) |
| Chat favorites, noise filter, Needs You dismissals | Client `~/.config/tm/config.toml` | No |
| Spam / blocked marks | Server `contact_marks` + sync events | Yes |
| Saved / pinned messages, todos, reminders | Client `~/.local/share/tm/*.json` | No (local annotations) |
| AI facts, tone, context notes, audit | Client `~/.local/share/tm/ai_*` | No |
| Scheduled sends (`send_at_ms`) | Mac outbox until fire time | Yes — `outbox.update` |

Client-local annotations survive Linux reinstalls of the UI binary but **do not** follow you to a second laptop unless you copy the data dir.

### Read path (inbox → screen)

```mermaid
sequenceDiagram
  participant chatdb as chat.db
  participant ingest as tmd ingest
  participant elog as event log
  participant api as HTTP /v1/sync
  participant client as tm / tm-gui
  participant ui as tm-shell ViewModel
  chatdb->>ingest: WAL watch + ROWID poll
  ingest->>elog: chat.upsert / message.upsert
  client->>api: long-poll cursor + epoch
  api->>client: events[]
  client->>client: apply to local SQLite
  client->>ui: snapshot → bubbles / list
```

1. Ingest opens `~/Library/Messages/chat.db` **read-only** (Full Disk Access on `/Applications/tmd.app`).
2. Rows map to proto `Chat` / `Message` (GUID ids; `reply_to_guid` ingested when Apple has a thread link).
3. Server appends monotonic events; clients long-poll and apply **idempotent upserts**.
4. On `reset: true` (epoch change), client drops chat/message cache, refetches `/v1/chats`, resumes.

### Send path (composer → Messages.app)

```mermaid
sequenceDiagram
  participant ui as tm / tm-gui
  participant outbox as client outbox
  participant api as POST /v1/messages
  participant worker as SendWorker
  participant as as AppleScript
  participant chatdb as chat.db
  ui->>outbox: SendMessage (+ optional send_at_ms)
  outbox->>api: client_id idempotency key
  api->>worker: queued (or agent_pending)
  Note over worker: if send_at_ms in future — sleep / re-enqueue
  worker->>as: send to chat id / buddy
  as->>chatdb: Messages writes row
  chatdb-->>api: ingest + reconcile → confirmed
  api-->>ui: outbox.update + message.upsert
```

| Mode | Behavior |
|---|---|
| Immediate | `queued` → `sending` → `sent` → `confirmed` (or `failed`) |
| **Send later** | Same outbox; worker **defers** until `send_at_ms` (Mac clock). GUI: **Later ▾**. CLI: `tm send --at 1h\|tonight\|tomorrow\|…` |
| **Agent pending** | `require_approval` → stays `agent_pending` until human Approve; then respects `send_at_ms` if set |
| Soft-quote reply | UI sets a reply banner; send prepends `> snippet` in text. **Does not** set Apple `reply_to_guid` (AppleScript cannot) |

True inline/threaded iMessage send needs private IMCore — researched and rejected for v1 ([spike/reply_send.md](spike/reply_send.md)).

### Shared UI brain (`tm-shell`)

```mermaid
flowchart LR
  keys[Keys / buttons]
  act[Action enum]
  state[AppState]
  vm[ViewModel]
  render[TUI or GUI paint]
  keys --> act
  act --> state
  state --> vm
  vm --> render
```

- **Actions** are the only way surfaces mutate state (send, overlays, favorites, saves, todos, reminders, reply target, …).
- **ViewModel** is pure projection: chat rows, bubbles (including quote headers, saved ★, delivery status), composer, overlays.
- Both `tm` and `tm-gui` call the same reducers so shortcuts and toolbar stay aligned.

### Feature layers (what talks to the Mac)

```mermaid
flowchart TB
  subgraph needs_tmd [Requires current tmd]
    sync[Sync / search / send]
    later[Send later]
    marks[Spam / blocked marks]
    attach[Attachments]
    health[Ingest / send health]
  end
  subgraph client_only [Client only — no tmd rebuild]
    saves[Saved + pin messages]
    todos[Message todos]
    remind[Reminders]
    soft[Soft-quote reply UI]
    ai[AI Brief / Feel / tone / facts]
    noise[Noise + chat favorites]
    needs[Needs You]
  end
```

After a **send-later**, health, schema, or protocol change, redeploy Mac with `make install-mac` / soki-ci `install-mac` and re-grant Full Disk Access if codesign changed. Pure UI/annotation features only need `make install-client` on the laptop. See [Updates, schema, and migration](#updates-schema-and-migration).

### Design system (operate mode)

Telegram-inspired chrome; dark default. Full tokens: [DESIGN.md](DESIGN.md).

| Pattern | How we use it |
|---|---|
| Favorites ★ | Chat pin to top; gold accent |
| Noise | All / People / Noise-only + manual marks |
| Overlays | Filterable lists, ↑↓, Enter, Esc (Saved / Todos / Reminders / Needs You / search) |
| Operate strip | Ready Replies + agent Pending Approve/Reject |
| Composer | Enter send · Shift+Enter newline · **Later ▾** schedule · Reply soft-quote |
| Theme | `theme` in config or `~/.config/tm/theme.yaml` — no one-off hex in widgets |

### Trust & pairing

```mermaid
flowchart LR
  pair[tmd pair / setup link]
  code[One-time code 10m]
  token[Device bearer token]
  scopes[Scopes on token]
  pair --> code
  code --> token
  token --> scopes
```

| Pairing | Typical scopes |
|---|---|
| `tm connect` (human) | Full trust — read, search, send, marks, … |
| Agent-style device | `read` + `search` + `send_pending` unless `full_trust` |

Agents discover live API shape via `GET /v1/help` and `GET /v1/capabilities` — no MCP.

### Security model (short)

- Bodies stay on the Mac; clients sync JSON over **your** network only.
- Prefer Tailscale; avoid `--lan` on untrusted networks.
- Pairing links carry a **code**, never a long-lived token.
- Revoke devices anytime: `tmd devices revoke <id>`.

---

## Quick start

### Mac (server)

```bash
make install-mac      # release → ~/.local/bin + tmd setup --yes + restart LaunchAgent
# From beast (also soki-ci project `tui-messages`):
#   soki-ci deploy run -p tui-messages -t install-mac --yes --wait
#   soki-ci deploy run -p tui-messages -t install-client --yes --wait
# first time / permissions only:
make install && tmd setup
```

Routine upgrades: **`make install-mac`**. The LaunchAgent runs **`/Applications/tmd.app`**, not a build-tree binary — grant Full Disk Access to that app.

`tmd setup` installs the app + LaunchAgent, binds loopback (+ Tailscale when up), waits for health, and prints a one-time `tm connect '…'` link (code valid **10 minutes**).

| Permission | Where | Why |
|---|---|---|
| Full Disk Access | System Settings → **Full Disk Access** → `/Applications/tmd.app` | Read `~/Library/Messages/chat.db` |
| Automation | **Automation** → tmd → **Messages** | Send via AppleScript |
| Contacts (optional) | **Contacts** | Resolve numbers to names |

### Client

```bash
tm connect 'tm://host:7878?code=XXXX-XXXX'
tm          # terminal
tm-gui      # desktop
```

Config lands in `~/.config/tm/config.toml` (`0600`). Linux rebuilds: `make install-client`.

### Network

| Option | Effect |
|---|---|
| *(default)* | `127.0.0.1` always. Also binds Tailscale IPv4 when that address is present · HTTP **7878** |
| `--tailscale-serve` | HTTPS on the tailnet (`tms://`, port 443) |
| `--lan` | Also bind `0.0.0.0` — trusted LAN only |

Tailscale is the recommended encrypted path. Loopback, `--lan`, or an explicit `--bind` also work.

---

## Updates, schema, and migration

Apple’s `chat.db` stays read-only. `tmd` never migrates or repairs it. Upgrades migrate **our** stores, adapt reads to Messages schema drift, and keep the last cache available when live ingest is down.

### What survives a restart or upgrade

| Store | Current version | Upgrade behavior |
|---|---|---|
| `tmd.db` | `2` | Opens today’s files and older `"1"` / unstamped v1 caches, then migrates forward |
| `auth.db` | `1` | Keeps device tokens and token hashes. Pairing codes still expire as before |
| Apple `chat.db` | Apple’s | Read-only probe. No writes |

Before the first mutating migration, `tmd` copies the database plus WAL/SHM into `~/Library/Application Support/tmd/backups/`. A data dir newer than this binary is refused with an upgrade-`tmd` error. `tmd uninstall` without `--purge` keeps the migrated databases. Re-pair only if `auth.db` was purged.

Routine Mac upgrade:

```bash
make install-mac
# or, from beast:
#   soki-ci deploy run -p tui-messages -t install-mac --yes --wait
make launch          # restart the LaunchAgent after a permission change
tmd doctor
```

Linux clients that need the new doctor/status strings: `make install-client` or soki-ci `install-client`. Protocol major stays `1`. New `/v1/info` fields are additive; older clients ignore them.

### Messages schema

On every `chat.db` open, `tmd` probes tables and columns and builds SQL from that live profile:

| Profile | Meaning |
|---|---|
| `macos26` | Current fixture shape, including emoji tapback columns |
| `legacy` | Core columns present; emoji column absent |
| `compatible` | Core present; some optional columns missing |
| `unsupported` | A required table or column is missing |

Compatible profiles keep ingesting. Missing optional fields fall back instead of failing every poll. An unsupported schema keeps serving the last cache, marks ingest failed, and `tmd doctor` reports **chat.db schema**. Upgrade `tmd` after Apple changes the core schema. If the profile changes after a successful ingest, `tmd` rebuilds the cache and bumps `epoch` so clients resnapshot.

### Ready cache vs live ingest

`GET /v1/info` `ready: true` means the cache is usable. After the first successful scan, `ready` stays true even if ingest later fails.

Authenticated `/v1/info` also returns `ingest` (`ok`, `live`, `last_sync_ms`, `schema_profile`) and `send` (`automation_ok`). Those objects never include filesystem paths. Public `/v1/info` stays minimal.

When the Mac is reachable and `ready`, but `ingest.ok` is false:

- `tm doctor` warns that the Mac cache is stale
- `tm` / `tm-gui` show **Cache stale**
- Clients keep reading the last synced cache

### After a macOS update or reboot

1. Log in. Confirm the LaunchAgent, Messages, and the network path clients use.
2. `tmd doctor`.
3. If Full Disk Access or Automation failed, re-grant **`/Applications/tmd.app`** and **Automation → Messages**, then `make launch`.
4. Contacts is optional. Enable **Contacts** for **tmd**, or grant Full Disk Access to **`/Applications/tmd.app`**. Adding the Contacts app itself to Full Disk Access does not help.
5. If doctor reports an unsupported `chat.db` schema, upgrade `tmd`, then run doctor again.
6. From a client, `tm doctor`. Re-pair only if `auth.db` was purged.

`tmd` waits for `chat.db` after login, restarts the ingest thread if it dies, and rebinds Tailscale if that address appears later. `health.json` records macOS version, schema profile, and codesign identity, and writes a final snapshot on shutdown.

---

## Product surfaces

### Operate chrome (`tm-gui`)

Toolbar buttons — not just keys. Priority actions stay on the bar; secondary ones live under **More ▾**.

| Button | Opens |
|---|---|
| **Needs You** | Waiting / promised / cold / noise-parked |
| **Photos** / **Feel** / **AI** / **Ask** / ★ | Thread actions (always on the bar) |
| **Pending N** | Agent sends waiting for Approve |
| **More ▾** → Tone / Me / Them / Context / Noise / Spam / Block / Help | Spill-over (keyboard shortcuts still work) |

**Ready Replies:** `[` / `]` cycle · Cmd/Ctrl+Y into composer · Cmd/Ctrl+X discard.  
**Agent pending:** Shift+A or the operate strip · Approve / Reject.

### AI (optional, bring your own key)

```toml
[ai]
enabled = true
base_url = "https://api.openai.com/v1"
# api_key_cmd = "op read ..."
model = "gpt-4o-mini"
draft_model = "groq/openai/gpt-oss-20b"
strip_visible = true
# auto_refresh = true
# Quiet after last message before auto Brief/Feel (ms); manual a/e ignore this.
# auto_refresh_settle_ms = 4000
# Min gap between successful auto refreshes (ms); manual a/e bypass.
# auto_refresh_min_interval_ms = 20000
```

| | |
|---|---|
| Brief strip | `a` |
| Feel / direction | `e` |
| Photo context | Brief / Feel caption recent images in the analysis window (cached) when the model supports vision |
| AI Coach (follow-up chat) | **Ask** · Ctrl+Shift+A (GUI) — multi-turn on current Brief/Feel; Save as note → context |
| Chat context notes | Shift+C · **Context** (private per-chat notes for Brief/Feel) |
| Draft critique | Ctrl-G |
| Reply chips | `1` / `2` / `3` |
| Tone profile | Shift+T · **Tone** · `tm tone` / `tm tone backfill` |

Keys never print via `tm config`. Env: `TM_AI_API_KEY`, `TM_AI_BASE_URL`, `TM_AI_MODEL`, `TM_AI_DRAFT_MODEL`.

### Favorites & noise

- **Favorites** — `*` / ★ · pinned to top (`favorite_guids`)
- **Noise filter** — All / People / Noise-only (`n` in GUI)
- **Manual noise** — Shift+N · **Noise** · `tm noise add|remove <chat>`
- **Spam & blocked** — server-synced hide list. GUI: Shift+S or **Spam**, then Spam/Block on a direct thread. TUI: `S` opens the list; in a direct thread Shift+S / Shift+B marks. `tm marks list` and `tm marks set <chat> spam|blocked|clear`. This does not block the sender in Messages.

### Message annotations & schedule

| Feature | UI | CLI | Storage |
|---|---|---|---|
| Save / pin message | `s` / `p` · Saved overlay `V` | `tm save list\|add\|rm` | `message_saves.json` |
| Todos from messages | `d` · Todos `L` | `tm todo list\|add\|done\|rm` | `message_todos.json` |
| Reminders | `H` / `M` · Reminders `@` | `tm remind list\|add\|due\|dismiss` | `message_reminders.json` |
| Soft-quote reply | `T` / **Reply** | — | Ephemeral composer banner |
| Send later | **Later ▾** presets | `tm send --at 15m\|1h\|tonight\|…` | Mac outbox `send_at_ms` |

---

## Agent access

No MCP. Agents shell to `tm … --json` or call HTTP with a paired bearer. Discover the live cookbook:

```bash
curl -sS "$TM_SERVER/v1/help"
curl -sS "$TM_SERVER/v1/capabilities"   # + Authorization for scopes
tm help --json
tm capabilities --json
```

| Command | Notes |
|---|---|
| `tm chats` / `tm history` / `tm search` | Read the inbox |
| `tm facts` | Local Them facts (no model call) |
| `tm tone` | Show / set / pause · `tm tone backfill` |
| `tm noise` | Manual noise marks |
| `tm marks` | Server-synced spam / blocked contacts |
| `tm save` / `tm todo` / `tm remind` | Local annotations (`--json`) |
| `tm send --pending` | Queue `agent_pending` — human Approves in the client |
| `tm send --at …` | Schedule on Mac outbox (needs current `tmd`) |
| `tm audit` | Local approve / reject / pending log |
| `tm send` | Immediate send — needs a **full-trust** device |

**Pairing scopes:** `tm connect` pairs **full trust**. Agent-style pairings default to `read` + `search` + `send_pending` unless `full_trust: true`. Prefer `--pending` so nothing hits Messages.app until you Approve.

**Exit codes:** `0` ok · `1` error · `2` not configured / unauthorized · `3` ambiguous · `4` not found · `5` send failed · `6` timeout.

Config / env: `~/.config/tm/config.toml` · `TM_SERVER` · `TM_TOKEN` · `TM_CONFIG_DIR` · `TM_DATA_DIR`. **Never** print the token.

---

## Keys (essentials)

Focus: list → thread → composer (`Tab`). Quit: `q` / `Ctrl-D`. Full map: press **`?`**.

| | |
|---|---|
| Open / send | `Enter` |
| Filter / jump | `/` · `Ctrl-K` |
| Favorite / noise mark | `*` · Shift+N |
| Saved / Todos / Reminders | `V` · `L` · `@` |
| Save / pin / todo / remind / reply | `s` · `p` · `d` · `H`/`M` · `T` |
| Needs You / Tone / pending | Shift+U · Shift+T · Shift+A |
| AI / Feel / Ask coach / Context / critique | `a` · `e` · Ctrl+Shift+A · Shift+C · Ctrl-G |
| Photos (GUI) | Shift+P · in lightbox: Open file / Show in folder / Save as… (`o` `f` `s`) |
| Open / save attachment | `o` open · `O` save to Downloads (TUI) · right-click on image (GUI) |
| Copy / paste | `y` · Ctrl-V |

Mouse works in the TUI; Shift-drag uses the terminal’s native selection.

---

## Themes

| Name | |
|---|---|
| `telegram-dark` | Default |
| `telegram-light` | Light surfaces |
| `high-contrast` | Plain borders, compact |

Set `theme = "…"` in config, or `TM_THEME=…`. Full override: `~/.config/tm/theme.yaml` — see [docs/theme.example.yaml](docs/theme.example.yaml). Respects `NO_COLOR` and `TM_REDUCED_MOTION`.

---

## Mac admin (`tmd`)

| | |
|---|---|
| `setup` | App, agent, network, permissions, pairing link |
| `pair` / `devices` | Codes · list · `devices revoke <id>` |
| `status` / `doctor` / `logs` | Health and ops |
| `make launch` | Restart the LaunchAgent after FDA / Contacts / Automation changes |
| `serve` | Foreground API |
| `uninstall` | Agent off · `--purge` wipes data |

---

## Troubleshooting

| Symptom | Fix |
|---|---|
| Can’t connect | Check the client’s network path to the Mac, then `tmd status` / `tmd doctor`. Tailscale is optional. |
| 401 after reinstall | `tmd pair` → `tm connect` again · or revoke the device. |
| Sends fail | Automation → Messages must pass; Messages.app running. |
| Later sends immediately | Mac `tmd` too old — `make install-mac` / soki-ci `install-mac`, then FDA toggle if codesign changed. |
| FDA prompts again | Re-run `tmd setup`; re-enable **`/Applications/tmd.app`** (OFF→ON after ad-hoc codesign), then `make launch`. |
| Cache stale | Mac is reachable and `ready`, but ingest is down. `tmd doctor` on the Mac; `tm doctor` warns on the client. |
| Contacts WARN | Grant **Contacts** to **tmd**, or Full Disk Access to **`/Applications/tmd.app`**. The Contacts app does not need Full Disk Access. |
| Unsupported chat.db schema | Upgrade `tmd`, then `tmd doctor`. The last cache stays readable until ingest can adapt. |
| After macOS update | Follow [After a macOS update or reboot](#after-a-macos-update-or-reboot). |
| Photos empty | Sync chats that have images, then reopen **Photos**. |
| Agent send stuck | Approve / Reject in GUI (Pending) or Shift+A. |

---

## Security

- Per-device bearer tokens; revoke anytime.
- Pairing codes: single-use, 10 minutes — links never carry a token.
- Prefer Tailscale / `tailscale serve`; avoid `--lan` on untrusted networks.
- Server data: `~/Library/Application Support/tmd`. Client: `~/.config/tm/config.toml`.
- Bodies stay on the Mac; clients sync JSON over your network only.

---

## v1 limits

- Reactions: display-only (no send).
- No read-receipt sync, typing indicators, or mark-as-read API.
- Soft-quote replies only — no true Apple `reply_to_guid` on outbound sends ([spike/reply_send.md](spike/reply_send.md)).
- Message saves / todos / reminders are **per client**, not multi-device sync.
- Scheduled send cancel API is not exposed yet (item stays queued until fire).
- Mac must stay awake and logged in (live `chat.db` / WAL) for ingest and send-later.
- Tested on recent macOS; chat GUIDs use the `any;…` form.

---

## Developers

Workspace: **tm-proto** · **tm-server** (`tmd`) · **tm-client** · **tm-shell** · **tm-tui** (`tm`) · **tm-gui**.

Start with **[Design & architecture](#design--architecture)** above, then:

| Doc | Contents |
|---|---|
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Module-level server/client detail, failure modes, test hooks |
| [docs/PROTOCOL.md](docs/PROTOCOL.md) | Wire format, sync cursor/epoch, outbox states |
| [docs/openapi.json](docs/openapi.json) | Machine-readable HTTP surface |
| [docs/SETUP.md](docs/SETUP.md) | Permissions and first-run ops |
| [PRODUCT.md](PRODUCT.md) | Jobs-to-be-done and constraints |
| [DESIGN.md](DESIGN.md) | Operate-mode tokens and UI patterns |
| [spike/reply_send.md](spike/reply_send.md) | Why threaded send is blocked |

```bash
make check    # fmt + clippy + test
make e2e
make dist
make install-client   # Linux tm + tm-gui → ~/.local/bin
make install-mac      # Mac tmd (or soki-ci target install-mac)
make launch           # Mac: restart com.tui-messages.tmd
```

```bash
curl -sS "$TM_SERVER/v1/capabilities"
curl -sS "$TM_SERVER/v1/help"
# Pair, then long-poll / send — see PROTOCOL.md
```

---

<p align="center">
  <em>Remote iMessage without surrendering the inbox.</em><br/>
  Star it if it scratched the itch — self-hosted tooling grows when people can find it.
</p>
