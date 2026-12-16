# tui-messages design system

Mode for product UI: **Operate**. Landing/docs may differ; app chrome stays restrained and familiar.

## Identity

Telegram-inspired messaging UI. Dark default (`telegram-dark`), optional `telegram-light` and `high-contrast`. Users can override via `~/.config/tm/theme.yaml` or `themes/<name>.yaml` (see `docs/theme.example.yaml`).

## Surfaces

| Surface | Stack | Notes |
|---|---|---|
| `tm` | ratatui | Full-screen TUI; keyboard-first; overlays for switcher, facts, help |
| `tm-gui` | egui | Same brain; richer media (Photos, Me dossier edit, search, attach) |
| Shared | `tm-shell` | Chat list, thread, composer, AI strip, overlays, noise/favorites |

## Color tokens (telegram-dark)

| Token | Hex | Use |
|---|---|---|
| bg | `#17212B` | App background |
| surface | `#232E3C` | Panels, list rows |
| text | `#F5F5F5` | Primary text |
| muted | `#7D8B99` | Secondary / timestamps |
| accent | `#2AABEE` | Focus, unread, primary actions |
| accent_fg | `#FFFFFF` | On accent |
| outgoing_bubble | `#2B5278` | From-me bubbles |
| incoming_bubble | `#242F3D` | Their bubbles |
| unread_badge | `#2AABEE` | Unread count |
| border / border_focused | `#0E1621` / `#2AABEE` | Chrome |
| ok / warn / err | `#4FAE4E` / `#E5A219` / `#E53935` | Status |
| ai_strip_bg / ai_chip_bg | `#1C2733` / `#2B5278` | AI strip |
| favorite | `#E5A219` | ★ pin |

## Layout & density

- `border`: rounded (default) or plain
- `density`: comfortable | compact
- `bubble_max_width_pct`: ~72
- `list_width_pct`: ~34
- `reduced_motion` / `NO_COLOR` / `TM_REDUCED_MOTION` respected

## Patterns to reuse (do not invent parallel chrome)

- **Favorites ★** — pin GUID list; gold accent; toggle on selection
- **Noise** — All / Hide / Only cycle; manual marks use the same list language as favorites (badge, not a new badge system)
- **Overlays** — filterable list, ↑↓, Enter confirm, Esc close (quick switcher, facts, Needs You)
- **AI strip** — sticky bottom-of-thread summary + reply chips `1`/`2`/`3`
- **AI Coach** — overlay follow-up chat on Brief/Feel (GUI Ask / Ctrl+Shift+A); outgoing/incoming bubble colors; primary Send, secondary Clear / Save as note; Esc closes. Advisory only — durable bits → context notes, then re-run Brief/Feel
- **Approve banner** — primary Approve, secondary Edit/Reject; same accent/ok hierarchy
- **Composer** — focus cycle list → thread → composer; Send on Enter

## Copy & hierarchy

- Short labels; no redundant headers
- Empty states teach the next action (“Nothing waiting — you’re clear”)
- Primary vs secondary actions: one accent primary per banner/overlay

## Anti-slop

- No purple gradients, nested cards, Inter-default stacks, or web-dashboard chrome in TUI/GUI
- New features extend shell view-models; theme tokens only; no one-off hex in widgets
