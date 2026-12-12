# tui-messages

<p align="center">
  <img src="docs/images/tm-icon.png" alt="tui-messages icon" width="128" height="128" />
</p>

**Your iMessage inbox — on every machine you own.**

![tui-messages TUI](docs/images/tui-messages-hero.jpg)

Mac keeps Messages signed in. Everything else — Linux laptop, second Mac, remote shell, even an agent — talks to it over your Tailscale network. No iCloud web hacks, no third-party cloud holding your threads. Just a small daemon on the Mac and a fast client wherever you are.

| | |
|---|---|
| **Terminal** | `tm` — full-screen ratatui client + agent-friendly CLI |
| **Desktop** | `tm-gui` — egui window with the same sync brain and richer media |
| **Server** | `tmd` — reads `chat.db`, sends via Messages.app, pairs devices once |

Self-hosted. Message bodies stay on your Mac. Tailscale (WireGuard) is the recommended transport.

---

## Why people care

- **Actually remote** — browse chats, history, reactions, and attachments from another machine; send text and files as if you were at the Mac.
- **AI that knows the thread** — optional brief summaries, reply chips, Feel/direction readings, draft critique, and Me/Them fact dossiers — without uploading your life to a chat product.
- **Per-chat photo album** — in `tm-gui`, **Photos** (Shift+P) shows images shared in the open conversation (with an optional All-chats toggle); open a preview, jump straight to the message.
- **Pair once, revoke anytime** — one-time `tm://` link, per-device tokens, no shared passwords.
- **Agent-ready CLI** — `tm chats`, `tm history`, `tm send`, `tm facts` with JSON stdout and stable exit codes for scripts and coding agents.

If you already live in the terminal (or want iMessage on Linux without surrendering privacy), this is the missing piece.

---

## Quick start

### Mac (server)

```bash
make install-mac      # release → ~/.local/bin + tmd setup --yes + restart LaunchAgent
# first time / permissions only:
make install && tmd setup
```

`make install` builds release binaries into `~/.local/bin`. On macOS the LaunchAgent runs **`/Applications/tmd.app`**, so routine upgrades should use **`make install-mac`**.

`tmd setup` (default, with LaunchAgent):

1. Installs `/Applications/tmd.app` (stable Full Disk Access target) and a `~/.local/bin/tmd` shim; codesign prefers Developer ID / Apple Development so FDA survives updates (falls back to ad-hoc).
2. Plans bind addresses: always `127.0.0.1`; plus Tailscale IPv4 when Tailscale is up; optionally `0.0.0.0` with `--lan` (prompts unless `--yes` or no Tailscale).
3. With `--tailscale-serve`, runs `tailscale serve --bg --https=443 http://127.0.0.1:<port>` (pairing links use `tms://` on port 443).
4. Writes `~/Library/LaunchAgents/com.tui-messages.tmd.plist` and `launchctl bootstrap` (unless `--no-agent`).
5. Waits up to 20s for `GET /v1/info` on localhost.
6. Polls `~/Library/Application Support/tmd/health.json` for ingest (Full Disk Access) and automation (Messages) for up to 180s; opens System Settings panes when needed.
7. Prints a `tm connect '…'` link and QR (single-use pairing code, 10 minutes).

**You must allow (grant the `.app`, not a build-tree binary):**

| Permission | Where | Why |
|---|---|---|
| Full Disk Access | System Settings → Privacy → **Full Disk Access** → `/Applications/tmd.app` | Read `~/Library/Messages/chat.db` |
| Automation | Privacy → **Automation** → `tmd` → **Messages** | Send via AppleScript |
| Contacts (optional) | Privacy → **Contacts** | Resolve phone numbers to names |

Re-run `tmd setup` after upgrading `tmd` if macOS asks for permissions again.

### Client

```bash
tm connect 'tm://host:7878?code=XXXX-XXXX'   # paste link from setup
tm                                           # full-screen TUI
tm-gui                                       # desktop UI (optional)
```

`tm connect` accepts a `tm://` or `tms://` link (code in query), or host[:port] with `--code`. Saves `~/.config/tm/config.toml` (mode `0600`, dir `0700`).

**Linux client (this repo):** after changes, `make update-beast` / `make install-client`.

### Network

Tailscale is the recommended path: setup binds loopback plus your Tailscale IP and prints a tailnet hostname when available. Plain HTTP on port **7878** (encrypted by WireGuard on Tailscale).

| Option | Effect |
|---|---|
| `--tailscale-serve` | HTTPS on tailnet via `tailscale serve` (`tms://` links, port 443) |
| `--lan` | Also bind `0.0.0.0` (unencrypted; use only on a trusted LAN) |
| `--no-agent` | Skip LaunchAgent; print `tmd serve …` for manual run |
| `tmd serve` | Foreground server: `--bind` (repeatable), `--port` (default 7878), `--data-dir` (`TMD_DATA_DIR`) |

---

## Highlights

### Terminal + desktop, one brain

`tm` and `tm-gui` share sync, outbox, favorites, noise filter, and AI state. Prefer the terminal for speed and scripts; open the GUI when you want a photo grid, Me dossier editing, or drag-and-drop attachments.

### AI (optional, bring your own key)

Configure any OpenAI-compatible endpoint in `~/.config/tm/config.toml`:

```toml
[ai]
enabled = true
base_url = "https://api.openai.com/v1"
# api_key = "sk-..."          # or prefer:
# api_key_cmd = "op read ..."
model = "gpt-4o-mini"
draft_model = "groq/openai/gpt-oss-20b"   # Ctrl-G draft critique
message_window = 40
auto_refresh = true
strip_visible = true
```

Env overrides: `TM_AI_API_KEY`, `TM_AI_BASE_URL`, `TM_AI_MODEL`, `TM_AI_DRAFT_MODEL`. Keys are never printed by `tm config`.

| Action | Keys / UI |
|---|---|
| Brief AI strip | `a` |
| Feel / direction | `e` |
| Them facts | `F` / Shift+F · **Them** |
| Me dossier | Shift+D · **Me** (GUI) |
| Draft critique | Ctrl-G |
| Reply chips | `1` / `2` / `3` |
| Photo album | Shift+P · **Photos** (GUI) |

### Photos library (`tm-gui`)

**Photos** opens on the conversation you’re viewing and lists image attachments from that chat’s local sync cache. Toggle **All chats** in the album toolbar if you want the wider library. Click a thumb for a lightbox; **Open in chat** jumps to that message. Images appear as the thread syncs — scroll history if needed, then reopen Photos.

### Images in the terminal

Select an image message for a preview. Kitty / Sixel / iTerm2 get real pixel graphics; other terminals fall back to Unicode braille. HEIC uses ImageMagick (`magick`) when available. Press `o` to open the full file externally.

---

## TUI key bindings

Focus cycle (Tab): Chat list → Thread → Composer → Chat list. Quit with `q` (list/thread), `Ctrl-D`, or `Ctrl-C` (confirm if the composer has text).

Mouse: click a chat to open it; click a bubble to select; **double-click** or **right-click** a bubble to copy (2FA code when present); **middle-click** pastes into the composer; scroll the list/thread. For arbitrary text selection, **Shift-drag** (kitty/iTerm) uses the terminal’s native clipboard.

**Font size:** `+` / `-` in the list or thread (or `Ctrl-+` / `Ctrl--` anywhere) changes the **terminal font** in kitty (via remote control) or iTerm2, and saves `font_size` in `~/.config/tm/config.toml` (override with `TM_FONT_SIZE`). Kitty needs `allow_remote_control` + `listen_on` (socket-only is fine). Optional layout density remains as `ui_scale` / `TM_UI_SCALE` if you edit config by hand.

| Keys | Chat list | Thread | Composer |
|---|---|---|---|
| `j` / `↓`, `k` / `↑` | move selection | scroll newer / older | — |
| `g` / `G` | top / bottom | — | — |
| `Enter`, `l`, `→` | open chat → composer | — | send (if non-empty) |
| `/` | filter chats | — | — |
| `n` | new message overlay | — | — |
| `Ctrl-k` | quick switcher | — | — |
| `?` | help overlay | help overlay | — |
| `q` | quit | quit | — (types `q`; use `Ctrl-D`) |
| `+` / `-` | font larger / smaller | font larger / smaller | use `Ctrl-+` / `Ctrl--` |
| `R` / `Ctrl-R` / `F5` | refresh sync | refresh sync | `Ctrl-R` / `F5` |
| `Tab` | → thread (if chat open) | → composer or list | → list |
| `Esc` | exit filter | cycle focus | → thread |
| `PgUp`/`PgDn`, `Home`/`End` | — | scroll | — |
| `r` | — | retry last failed send | — |
| `j` / `k` | move list | **select** message (highlight) | — |
| `y` / `c` / `Ctrl-Shift-C` | — | copy selection (2FA **code** if present) | `Ctrl-Y` copies |
| `Y` | — | copy full selected message text | — |
| `Ctrl/Cmd-V` | paste → composer | paste → composer | paste into composer |
| `o` | — | open newest attachment | — |
| `Ctrl-T` | send composer text as file path (any focus) | send composer text as file path (any focus) | send composer text as file path |
| `*` | toggle favorite (pin to top) | toggle favorite | — |
| `a` | toggle AI strip | toggle AI strip | — |
| `e` | Feel reading | Feel reading | — |
| `F` | facts overlay (open chat) | facts overlay | — |
| `Ctrl-G` | grade composer draft | grade composer draft | grade draft (fit/spelling/rewrite) |
| `1`/`2`/`3` | — | fill AI reply chip | fill chip if composer empty |
| `Enter` + Shift/Alt/Ctrl | — | — | newline |
| `Ctrl-D` | quit | quit | quit |
| `Ctrl-C` | quit (confirm if typing in composer) | quit | quit |

**GUI extras:** Ctrl+F message search · Shift+D Me dossier · Shift+P Photos album · drag/drop & clipboard screenshots.

Overlays: `↑`/`↓`, `Ctrl-p`/`Ctrl-n`, type to filter, `Enter` to confirm, `Esc` to close.

### Favorites & noise filter

- **Favorites** — `*` (TUI) or ★ (GUI) pins a chat to the top (`favorite_guids` in config).
- **Noise** — cycle All / Hide / Only for short-code OTP & bank chats (`n` in GUI; saved as `noise_filter`).

---

## Themes

The TUI ships with a Telegram-inspired look. Built-ins:

| Name | Notes |
|---|---|
| `telegram-dark` | Default |
| `telegram-light` | Light surfaces |
| `high-contrast` | Plain borders, compact density |

**Select a theme**

- `~/.config/tm/config.toml`: `theme = "telegram-light"`
- Env: `TM_THEME=high-contrast` (wins over config when set)
- Drop a full override at `~/.config/tm/theme.yaml`, or named files under `~/.config/tm/themes/<name>.yaml`

See [docs/theme.example.yaml](docs/theme.example.yaml) for the schema (colors, `border`, `density`, `bubble_max_width_pct`, `list_width_pct`, `reduced_motion`). Invalid YAML falls back to `telegram-dark` with a warning. `NO_COLOR=1` strips colors to modifiers only. `TM_REDUCED_MOTION=1` (or `reduced_motion: true` in YAML) keeps chrome static.

`tm config --json` reports `theme`, `theme_active`, and `theme_path`.

---

## Agent CLI (`tm`)

Prefer `tm … --json` over raw HTTP. Discover the live cookbook at `GET /v1/help` and feature flags at `GET /v1/capabilities` (no token required; a bearer token adds scopes, limits, and a CLI hint). Machine-readable API: `GET /v1/openapi.json`.

| Command | Flags | JSON stdout |
|---|---|---|
| `connect` | `[target]`, `--code`, `--name`, `--json` | `connected`, `server` |
| `doctor` | `--json` | check array |
| `chats` | `--limit` (default 50), `--json` | `{ "chats": [Chat] }` |
| `history` | `<chat>`, `--limit` (50), `--json` | `{ "chat", "messages" }` |
| `search` | `<query>`, `--limit` (default 50, max 100), `--json` | `{ "query", "hits" }` |
| `send` | `--chat` \| `--to`, `[text]`, `--no-wait`, `--json` | `OutboxItem` |
| `capabilities` | `--json` | CLI + exit codes + env |
| `config` | `--json` | path, redacted secrets |
| `facts` | `[chat]` \| `--open`, `--json` | AI facts for a chat |
| `noise` | `list` \| `add <chat>` \| `remove <chat>`, `--json` | manual noise GUIDs |
| *(no subcommand)* | `--json` | TUI |

**Exit codes:** `0` ok · `1` error · `2` not configured / unauthorized · `3` ambiguous chat · `4` not found · `5` send failed · `6` timeout. With `--json`, errors go to stderr as `{"error":{"code","message"}}`.

Config: `~/.config/tm/config.toml`. Overrides: `TM_SERVER`, `TM_TOKEN`, `TM_CONFIG_DIR`, `TM_DATA_DIR`; optional `token_cmd` in file.

---

## Mac admin CLI (`tmd`)

| Command | Purpose |
|---|---|
| `setup` | Install binary, agent, network, permissions, pairing link (`--tailscale-serve`, `--lan`, `--yes`, `--no-agent`) |
| `pair` | New pairing code/link (`--name`, `--json`) |
| `devices` | List paired devices; `devices revoke <id>` (prefix match) |
| `status` | LaunchAgent, HTTP, `health.json`, device count (`--json`) |
| `logs` | Tail `~/Library/Application Support/tmd/tmd.log` (`-n` 100, `-f`) |
| `doctor` | Health checks; exits 1 on any FAIL |
| `uninstall` | Remove LaunchAgent; `--purge` deletes data dir (confirm; `TMD_ASSUME_YES=1` with `--json`) |
| `serve` | Run API in foreground |

Global `tmd --json` where supported.

---

## Troubleshooting

| Symptom | Fix |
|---|---|
| `tm` can’t connect | Tailscale up on both sides? `tmd status` / `tmd doctor`. Try link host from setup. LAN: `tmd setup --lan --yes`. |
| 401 after reinstall | Old token revoked; `tmd pair` on Mac, `tm connect` again. Or `tmd devices revoke <id>`. |
| Messages permission never appeared | Run `tmd setup` in Terminal; check Automation for **tmd** / `tmd.app` → Messages. |
| No contact names | Grant Contacts or Full Disk Access for AddressBook; optional. |
| Messages not sending | `tmd doctor`: Automation must pass; Messages.app running. |
| Binary updated, macOS prompts again | Re-run `tmd setup`; re-enable **`/Applications/tmd.app`** in Full Disk Access if the signing identity changed. |
| Photos album empty | Open chats that contain images so they sync into the client cache, then reopen **Photos**. |

---

## Security

- Per-device bearer tokens; revoke with `tmd devices revoke`.
- Pairing codes: single-use, **10 minutes** (`PAIRING_CODE_TTL_SECS=600`); links carry code only, never a token.
- Transport: Tailscale/WireGuard or `tailscale serve` TLS; avoid `--lan` on untrusted networks.
- Default binds: `127.0.0.1` + Tailscale IP; not exposed to the whole internet unless you choose LAN.
- Server data: `~/Library/Application Support/tmd` (`tmd.db`, `auth.db`, `health.json`, `tmd.log`). Client: `~/.config/tm/config.toml`. Message bodies stay on your Mac; API clients receive synced JSON only.

---

## v1 limitations

- Attachments: download via `GET /v1/attachments/{id}`; in the TUI press `o` to open. Send a file by typing/pasting a path in the composer and pressing `Ctrl-T` (GUI: Attach / drop / clipboard image).
- Tapbacks/reactions are folded onto parent messages and shown under bubbles (display-only; no send).
- No read-receipts sync, typing indicators, or mark-as-read over the API.
- Tested on **macOS 26**; chat GUIDs are `any;…` form.
- Mac must stay awake and logged in; daemon reads live `chat.db` (WAL).

---

## Developers

Workspace (`Cargo.toml`): `crates/proto` (**tm-proto**), `crates/server` (**tm-server**, bin `tmd`), `crates/client` (**tm-client**), `crates/shell` (**tm-shell**), `crates/tui` (**tm-tui**, bin `tm`), `crates/gui` (**tm-gui**, bin `tm-gui`).

```bash
make check    # fmt + clippy + test
make e2e      # tm-server e2e_sync + e2e_binaries
make dist     # release tarball under dist/
```

**Server test env:** `TMD_DATA_DIR`, `TMD_CHAT_DB`, `TMD_SENDER=dry-run`, `TMD_SERVER_NAME`.

**Protocol:** [docs/PROTOCOL.md](docs/PROTOCOL.md) · [docs/openapi.json](docs/openapi.json) · live `GET /v1/help`, `GET /v1/capabilities`, `GET /v1/openapi.json`

**Minimal third-party client (curl):**

```bash
# 0) Discover (no token). A bearer token extends /v1/capabilities.
curl -sS "http://mac:7878/v1/capabilities"
curl -sS "http://mac:7878/v1/help"

# 1) Pair (code from tmd setup / tmd pair)
curl -sS -X POST "http://mac:7878/v1/pair" \
  -H 'Content-Type: application/json' \
  -d '{"code":"ABCD-EFGH","device_name":"script"}'
# → save token

# 2) Long-poll sync
curl -sS "http://mac:7878/v1/sync?cursor=0&wait=25" \
  -H "Authorization: Bearer tm_…"

# 3) Send
curl -sS -X POST "http://mac:7878/v1/messages" \
  -H "Authorization: Bearer tm_…" -H 'Content-Type: application/json' \
  -d '{"client_id":"'$(uuidgen)'","chat_guid":"any;-;+15551234567","text":"hi"}'
```

More: [docs/SETUP.md](docs/SETUP.md), [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Star the repo

If remote iMessage from Linux (or a second Mac) scratched an itch for you — star it, file issues, and tell someone who still SSHs into a Mac just to reply. Self-hosted messaging tooling only grows when people can find it.
