# Spike: sending TRUE iMessage inline / threaded replies

**Date:** 2025-12-14 (research only; no production changes)  
**Question:** Can `tmd` send a message that Messages.app shows as an inline reply (with correct `reply_to_guid` / `thread_originator_guid` on the outgoing row) using **only** supported automation — AppleScript, Shortcuts, App Intents, URL schemes — **without** writing to `chat.db`?

## Verdict

**Not possible** with any public, supported send path available to `tmd` today.

TRUE threaded send requires the same private **IMCore / MessageKit** pipeline Messages uses internally (optionally via an injected helper). That is outside tmd’s v1 “AppleScript behind `Sender`” model and conflicts with read-only `chat.db` ingest.

**Do not** wire `reply_to` on `SendRequest` or change the production send path until a dedicated non–AppleScript backend exists and is proven on a live Mac.

---

## What “TRUE” means (read path already models this)

From Phase 0 schema work ([`spike/findings.md`](findings.md) §2, macOS 26.2):

| DB column | Role |
|-----------|------|
| `thread_originator_guid` | Thread root for inline-reply UI (~442 messages in sample DB) |
| `reply_to_guid` | Direct parent message for the reply link |

The server exposes a single client field `reply_to_guid` on [`Message`](../../crates/proto/src/model.rs), populated as `thread_originator_guid.or(reply_to_guid)` when mapping rows ([`crates/server/src/chatdb/map.rs`](../../crates/server/src/chatdb/map.rs)).

A **TRUE** send is one where Messages creates the outgoing row with those fields set **at send time**, so:

- Native Messages UI shows the bubble in the inline-reply lane (not merely quoted text in the body).
- Peers’ devices see the same threading metadata over iMessage.
- tmd ingest picks up the correct `reply_to_guid` on reconciliation — not a client-side fiction.

This is **not** the same as `associated_message_guid` + `associated_message_type` 2000–3005 (tapbacks/reactions), which Shortcuts exposes separately as “Send Message Reaction.”

---

## Current production send path (baseline)

[`crates/server/src/sender/applescript.rs`](../../crates/server/src/sender/applescript.rs) (same scripts as [`spike/src/send.rs`](src/send.rs)):

```applescript
tell application "Messages"
    set targetChat to chat id chatGuid
    send bodyText to targetChat
end tell
```

[`SendRequest`](../../crates/proto/src/api.rs) has `client_id`, `chat_guid` / `to`, `text`, `attachment_id`, `require_approval` — **no** reply target.

[`docs/ARCHITECTURE.md`](../docs/ARCHITECTURE.md) explicitly: *“AppleScript behind `Sender` trait — ships v1 without private IMCore; room for a future backend.”*

---

## Evidence by automation surface

### 1. AppleScript / `osascript` (Messages scripting dictionary)

**Finding:** The only documented `send` command is:

```text
send : direct-parameter (text | file), to: (participant | chat)
```

There is no parameter for `message`, `reply`, `selectedMessageGuid`, `thread`, or similar. Handlers like `on message received …` receive context but cannot attach that context to an outgoing `send` as an inline reply — community patterns always `send … to theBuddy` / `to theChat` as a new top-level bubble ([46b.it iMessage scripting](https://46b.it/2012/hacking-with-imessage/), [`spike/findings.md`](findings.md) §6).

Third-party triage on the same question ([openclaw/imsg#65](https://github.com/steipete/imsg/issues/65), closed **not planned** for AppleScript):

> AppleScript only exposes `send` with a text/file direct parameter and a `to` participant/chat target; it does not expose an inline-reply target.

Dictionary shape independently verified on macOS 26.x by other tooling (e.g. [claude-connector-apple-messages](https://github.com/falconbradley/claude-connector-apple-messages)): `send` + `to:` only; `chat` has `id` (GUID) for addressing.

**Conclusion:** AppleScript cannot set `reply_to_guid` / `thread_originator_guid`.

### 2. Shortcuts (“Send Message” and related)

**Finding:** The stock **Send Message** action sends body + recipient(s). It does not accept a prior message GUID or thread anchor.

- [Shortcut Actions catalog](https://www.shortcutactions.com/actions/app/messages): **Send Message** = generic send; **Send Message Reaction** attaches a reaction to a `MessageEntity` (tapback semantics), not a new inline-reply text bubble.
- [Franz iMessage support](https://meetfranz.com/support/imessage-in-franz) (shipping product on official APIs): *“Replying to one specific message … Reply is in the menu but greyed out”* — they send via a user-installed Shortcut + read `chat.db`; Apple still offers no Shortcut to target one message for a **send**.

Hermes / `icloudBotGPT`-style automations use Shortcuts for **inbound** webhooks and `imsg send` or AppleScript for **outbound** plain text — no threaded outbound.

**Conclusion:** Shortcuts do not provide TRUE threaded **send**.

### 3. App Intents / SiriKit (`INSendMessageIntent`, Messages App Intents schema)

**Finding:** [`INSendMessageIntent`](https://developer.apple.com/documentation/intents/insendmessageintent) carries recipients, body, conversation id, attachments — **no** reply-to message GUID or thread originator. Same gap as Shortcuts: public Intents surface is “compose a new message,” not “reply in-thread to GUID X.”

**Conclusion:** No public App Intent for inline-reply send on macOS.

### 4. URL schemes (`imessage:`, `sms:`)

**Finding:** `imessage:` / `sms:` open Messages with recipient and body prefilled ([MCP Messages connector notes](https://github.com/falconbradley/claude-connector-apple-messages)). No documented query parameter for reply target. Human must press Send; still not threaded.

**Conclusion:** Not suitable for daemon threaded send.

### 5. GUI automation (Accessibility / System Events / ⌘R “Reply to Last Message”)

**Finding:** Messages supports **Reply** in UI ([AppleVis Messages guide](https://applevis.com/guides/macs-messages-app-explained)) — focus a message → Reply, or ⌘R for last message. In theory Accessibility could drive this.

**Why we reject this for tmd:**

- Not a **supported API**; breaks across macOS versions, locales, window focus, and group vs 1:1 layouts.
- Requires activating Messages UI (violates tmd’s non-foreground `send` design).
- No guarantee the resulting row’s GUID is available without ingest race.
- TCC: Accessibility + Automation, brittle under remote/headless daemon use.

**Conclusion:** Out of scope; not a “clearly working public API.”

### 6. Post-send `chat.db` UPDATE (private writes)

**Finding:** Columns are writable in SQLite, but:

- `chat.db` is owned by Messages + imagent; WAL is live ([`spike/findings.md`](findings.md) §2–4). tmd opens **read-only** by design.
- Patching `reply_to_guid` / `thread_originator_guid` **after** AppleScript `send` does not go through MessageKit’s send pipeline; UI on other devices and sometimes the local UI will **not** match the hacked row ([imsg#65 maintainer comment](https://github.com/steipete/imsg/issues/65)).
- On macOS 26+, IMCore also expects a derived **`threadIdentifier`** string (`IMCreateThreadIdentifierForMessagePartChatItem`), not just GUID columns ([openclaw/imsg commit 2d7b506](https://github.com/openclaw/imsg/commit/2d7b506d1736bc2f793117243d926073466acbe8)) — a DB-only patch cannot set that.

**Conclusion:** Exclude from tmd; inconsistent with product safety and ingest model.

### 7. Private IMCore / injected bridge (reference only — not supported automation)

**Finding:** TRUE threaded send **is** implemented in the wild by:

- Loading parent `IMMessage` by GUID (`selectedMessageGuid`).
- Deriving thread id via `IMMessagePartChatItem` + `IMCreateThreadIdentifierForMessagePartChatItem`.
- Setting `threadIdentifier` / `threadOriginator` on outgoing `IMMessage` before send ([BlueBubbles IMCore docs](https://docs.bluebubbles.app/private-api/imcore-documentation), [imsg bridge](https://github.com/openclaw/imsg/pull/145)).

Requirements typically include SIP disabled, code injection into `Messages.app`, and maintaining parity across macOS upgrades — explicitly **not** AppleScript/Shortcuts.

[imsg RPC](https://github.com/steipete/imsg/issues/144) documents fail-closed behavior: `reply_to requires bridge transport; AppleScript fallback cannot send threaded replies`.

This is the only path with credible E2E proof of correct `reply_to_guid` + `thread_originator_guid` in `chat.db`.

**Conclusion:** Technically **possible**, but **not** via supported automation and **not** aligned with tmd v1 constraints.

---

## Experimental gap on this spike host

[`spike/findings.md`](findings.md) §6: AppleScript probes were **blocked** (Automation TCC / hang) on the spike machine; send scripts were **compile-checked** only. This spike does **not** add new live-send experiments on macOS — the absence of a reply parameter in the scripting dictionary is sufficient negative evidence, corroborated by imsg/BlueBubbles/Franz.

If Barry wants a one-line confirmation on a granted Mac: run `sdef` / Script Editor dictionary on `Messages.app` and search `send` — expect no reply-related parameters.

---

## Recommendation

| Area | Action |
|------|--------|
| **Production send** | Keep current AppleScript `send` only. **No** `reply_to` on `SendRequest`, proto, or shell/gui plumbing in this phase. |
| **UX / agents** | **Soft-quote only:** when the user replies to a selected message in tm-gui/tm, prepend a quoted excerpt (and optional `›` / attribution line) in `text` before `POST /v1/messages`. Recipients see context; Messages treats it as a normal message. |
| **Read / display** | Continue surfacing `reply_to_guid` on ingested messages for layout/context (future UI can indent or label “in reply to …” on the **read** side without send support). |
| **Capabilities** | Do **not** advertise `send.reply` / `send.thread` in `/v1/capabilities` until a proven sender exists. |
| **Future backend** | If TRUE threads become a requirement, add a **separate** `Sender` implementation (IMCore bridge or documented third-party helper), feature-flagged, with explicit security/SIP tradeoff docs — analogous to imsg private API mode, not an extension of `applescript.rs`. |
| **Anti-patterns** | Reject post-send `chat.db` mutation and Accessibility-driven Reply UI for the daemon. |

---

## Summary table

| Mechanism | TRUE threaded send? | tmd-fit? |
|-----------|---------------------|----------|
| AppleScript `send` | No | Yes (current) |
| Shortcuts Send Message | No | N/A |
| Shortcuts Send Reaction | Tapback only | N/A |
| `INSendMessageIntent` / App Intents | No | N/A |
| `imessage:` URL | No (draft only) | N/A |
| Accessibility / ⌘R | Unreliable | No |
| Post-send `chat.db` UPDATE | Broken / unsafe | **No** |
| IMCore / injected bridge | Yes | Future, private API |

**Bottom line:** Ingest can **read** thread metadata; supported automation cannot **write** it on send. Stay with **soft-quote** for outbound context until a deliberate private-API sender is scoped and tested.