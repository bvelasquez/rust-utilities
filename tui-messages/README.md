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

Message bodies stay on your Mac. Tailscale (WireGuard) is the recommended transport.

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
| *(default)* | `127.0.0.1` + Tailscale IPv4 · HTTP **7878** under WireGuard |
| `--tailscale-serve` | HTTPS on the tailnet (`tms://`, port 443) |
| `--lan` | Also bind `0.0.0.0` — trusted LAN only |

---

## Product surfaces

### Operate chrome (`tm-gui`)

Toolbar buttons — not just keys. Priority actions stay on the bar; secondary ones live under **More ▾**.

| Button | Opens |
|---|---|
| **Needs You** | Waiting / promised / cold / noise-parked |
| **Photos** / **Feel** / **AI** / ★ | Thread actions (always on the bar) |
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
| `tm send --pending` | Queue `agent_pending` — human Approves in the client |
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
| Needs You / Tone / pending | Shift+U · Shift+T · Shift+A |
| AI / Feel / Context / critique | `a` · `e` · Shift+C · Ctrl-G |
| Photos (GUI) | Shift+P |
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
| `serve` | Foreground API |
| `uninstall` | Agent off · `--purge` wipes data |

---

## Troubleshooting

| Symptom | Fix |
|---|---|
| Can’t connect | Tailscale up? `tmd status` / `tmd doctor`. |
| 401 after reinstall | `tmd pair` → `tm connect` again · or revoke the device. |
| Sends fail | Automation → Messages must pass; Messages.app running. |
| FDA prompts again | Re-run `tmd setup`; re-enable **`/Applications/tmd.app`**. |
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
- Mac must stay awake and logged in (live `chat.db` / WAL).
- Tested on recent macOS; chat GUIDs use the `any;…` form.

---

## Developers

Workspace: **tm-proto** · **tm-server** (`tmd`) · **tm-client** · **tm-shell** · **tm-tui** (`tm`) · **tm-gui**.

```bash
make check    # fmt + clippy + test
make e2e
make dist
```

Protocol: [docs/PROTOCOL.md](docs/PROTOCOL.md) · [docs/openapi.json](docs/openapi.json) · live `GET /v1/help` · `GET /v1/capabilities` · `GET /v1/openapi.json`

```bash
curl -sS "$TM_SERVER/v1/capabilities"
curl -sS "$TM_SERVER/v1/help"
# Pair, then long-poll / send — see PROTOCOL.md
```

More: [docs/SETUP.md](docs/SETUP.md) · [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) · [PRODUCT.md](PRODUCT.md) · [DESIGN.md](DESIGN.md)

---

<p align="center">
  <em>Remote iMessage without surrendering the inbox.</em><br/>
  Star it if it scratched the itch — self-hosted tooling grows when people can find it.
</p>
