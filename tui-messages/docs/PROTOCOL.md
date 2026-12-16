# tui-messages protocol, version 1

Normative specification of the HTTP/JSON API between the Mac-side server
(`tmd`) and clients (`tm` and third-party). The Rust types in `crates/proto`
match this document; if they ever disagree, fix the code.

Design goals: open, curl-able, any language, reliable convergence. Transport
is plain HTTP/1.1 (HTTP/2 allowed) with JSON bodies. Encryption is provided by
the network layer (Tailscale/WireGuard) or by TLS in front of the server
(`tailscale serve`, a reverse proxy; `tms://` links).

## 1. Conventions

- Base path: `/v1`. A breaking change bumps the major version; the server
  advertises it as `protocol` in `GET /v1/info` and clients MUST refuse a
  different major.
- Content type: `application/json; charset=utf-8`. Servers MAY gzip responses
  when the client sends `Accept-Encoding: gzip`.
- Timestamps: integer Unix epoch **milliseconds**, field names end in `_ms`.
- IDs (`guid`, `client_id`, `device_id`, `server_id`, `epoch`): opaque strings.
- Optional fields are omitted when absent. Clients MUST ignore unknown fields
  and unknown event types.
- Authentication: `Authorization: Bearer <token>` on every endpoint except
  `GET /v1/info` (minimal form), `GET /v1/capabilities` (public form),
  `GET /v1/help`, `GET /v1/openapi.json`, and `POST /v1/pair`. A missing or
  invalid token on `/v1/info` and `/v1/capabilities` is the public form, not
  `401`. Other routes return `401 unauthorized`.
- Errors: non-2xx responses carry
  `{"error":{"code":"<code>","message":"<text>","retry_after_ms":<optional>}}`.

| code | HTTP | meaning |
|---|---|---|
| `bad_request` | 400 | malformed or invalid input |
| `unauthorized` | 401 | missing/invalid/revoked token |
| `forbidden` | 403 | not allowed |
| `pairing_code_invalid` | 403 | wrong, expired or used pairing code |
| `not_found` | 404 | unknown resource |
| `conflict` | 409 | e.g. `client_id` reused with a different body |
| `rate_limited` | 429 | too many attempts; honor `retry_after_ms` |
| `internal` | 500 | server bug |
| `not_implemented` | 501 | reserved feature |
| `unavailable` | 503 | initial cache scan still running, or chat.db unreadable. Retryable: honor `Retry-After` and `retry_after_ms` (the server uses 2 seconds during the initial scan) |

## 2. Data model

### Chat
```json
{
  "guid": "any;-;+15551234567",
  "kind": "direct",               // "direct" | "group"
  "name": "Alex Doe",             // resolved list title
  "group_name": "Ski Trip",       // optional, user-set group name
  "service": "iMessage",          // iMessage | SMS | RCS | ...
  "participants": [{"handle": "+15551234567", "name": "Alex Doe"}],
  "last_message": {"guid": "…", "text": "see you", "is_from_me": false, "sent_ms": 1700000000000},
  "last_activity_ms": 1700000000000,
  "unread_count": 2,              // read-only mirror of Messages
  "archived": false
}
```
`guid` is stored verbatim from Messages and opaque to clients. On macOS 26 all
chat GUIDs start with `any;` (`any;-;<handle>` direct, `any;+;chat…` group).

### Message
```json
{
  "guid": "5F2C…",
  "chat_guid": "any;-;+15551234567",
  "is_from_me": false,
  "sender": {"handle": "+15551234567", "name": "Alex Doe"},  // absent when from me
  "kind": "text",                 // "text" | "attachment" | "app" | "system"
  "text": "hello",                // may be empty for attachment/app
  "sent_ms": 1700000000000,
  "delivered_ms": 1700000001000,
  "read_ms": 1700000050000,
  "edited_ms": 1700000090000,
  "retracted": false,
  "service": "iMessage",
  "state": "delivered",           // only if is_from_me: sent|delivered|read|failed
  "client_id": "…",               // set if sent via the outbox
  "reply_to_guid": "…",
  "attachments": [{"id": "…", "name": "IMG_1.heic", "mime": "image/heic", "size": 12345}],
  "reactions": [{"kind": "love", "sender": {...}, "is_from_me": false, "ms": 1700000100000}]
}
```
v1 servers render attachment-only messages with `kind:"attachment"` and an empty
`text`; clients SHOULD show a placeholder such as `[Attachment]`. Download the
bytes with `GET /v1/attachments/{id}`. `reactions` MAY be empty in v1; sending
a reaction is not implemented.

### Event
Every event is `{"seq": <int>, "ts_ms": <int>, "type": "<type>", …payload}`.

| type | payload | semantics |
|---|---|---|
| `chat.upsert` | `chat` | create or replace (idempotent, last write wins) |
| `message.upsert` | `message` | create or replace |
| `message.delete` | `guid`, `chat_guid` | remove from local view |
| `outbox.update` | `outbox` | an outbox item changed state |
| `contact.mark` | `handle`, `status` (`spam` \| `blocked` \| `clear`), `updated_ms` | last write wins; `clear` deletes the mark |

### OutboxItem
```json
{"client_id":"…","chat_guid":"…","to":null,"text":"hi",
 "state":"confirmed","message_guid":"…","error":null,
 "created_ms":1,"updated_ms":2,"send_at_ms":null}
```
`send_at_ms` (optional): Unix epoch milliseconds. When set, the server keeps
the item `queued` until `now >= send_at_ms` before calling Messages. With
`require_approval`, human approve happens first, then the wait.
States: `queued` → `sending` → `sent` → `confirmed`, or `failed`. `sent` = the
Messages app accepted it. `confirmed` = the real row was found; `message_guid`
is set. If a `sent` item is never matched it stays `sent`; the normal
`message.upsert` still arrives and clients dedupe by `guid`/`client_id`.

## 3. Endpoints

### `GET /v1/info` (no auth, minimal)
Returns `name`, `server_id`, `version`, `protocol`, `pairing_open`, and
`ready`. With a valid token it additionally returns `capabilities` (e.g.
`send.text`, `sync.longpoll`, `pairing`), `epoch` and `head`, plus optional
`ingest` (`ok`, `live`, `last_sync_ms`, `schema_profile`) and `send`
(`automation_ok`). Those health objects never include filesystem paths.
Clients use the minimal form to verify a server before pairing. `ready` is
false while the initial chat.db scan is still filling the cache. After the
cache is usable, `ready` stays true even if ingest later fails; authenticated
clients read `ingest.ok` to detect a stale cache. `GET /v1/info` stays
available either way. Feature flags, token scopes, and limits are
`GET /v1/capabilities`. A public agent cookbook is `GET /v1/help`.

### `POST /v1/pair` (no auth)
Body `{"code":"K7QX-92MF","device_name":"beast-pc-linux","full_trust":false}`.
Optional `full_trust` defaults to `false` (agent scopes: `read`, `search`,
`send_pending`). `true` stores full trust for personal `tm connect`. Codes are
8 chars of the Crockford base32 alphabet shown as `XXXX-XXXX`, case-insensitive,
single use, valid 10 minutes. The server rate-limits failures (429 +
`retry_after_ms`). Success returns
`{"token":"tm_…","device_id":"…","server_id":"…","server_name":"…"}`. The token
is shown only once and stored hashed on the server.

### `GET /v1/devices`, `DELETE /v1/devices/{id}`
List paired devices (`current:true` marks the caller) and revoke one. A device
may revoke itself. Revoked tokens get `401 unauthorized`.

### `GET /v1/chats?limit=&before=&before_guid=`
Chats ordered by `last_activity_ms` descending, then `guid` ascending.
`limit` 1..=200 (default 100). `before` is a `last_activity_ms` from
`next_before`. `before_guid` is the companion from `next_before_guid`; together
they mean `(last_activity_ms < before) OR (last_activity_ms = before AND guid >
before_guid)`. `before` alone (no `before_guid`) stays the older strict
`last_activity_ms < before` cut, which skips the rest of a timestamp tie.
Response `{"epoch","cursor","chats":[…],"next_before","next_before_guid"}`.
`cursor` is the event head when the page was produced. Both next fields are
omitted when the list is exhausted. Until `ready` is true this endpoint
returns `503 unavailable` with `Retry-After`.

### `GET /v1/chats/{guid}/messages?limit=&before=`
The newest `limit` (1..=200, default 50) messages older than `before` (opaque
token from `next_before`), returned ascending by time. Response
`{"chat_guid","messages":[…],"next_before"}`. URL-encode the GUID. A `before`
token that is not `{sent_ms}:{guid}` is `400 bad_request`. Until `ready` is
true this endpoint returns `503 unavailable` with `Retry-After`.

### `GET /v1/sync?cursor=&epoch=&wait=&limit=`
The heart of the protocol. A cursor-based, ordered event feed.

- `cursor`: last `seq` the client applied (0 for a fresh client).
- `epoch`: epoch of the client's cache (omit when fresh).
- `wait`: long-poll up to N seconds (max 60) if there are no events yet; `0`
  or omitted returns immediately. Pure polling clients simply use `wait=0`.
  The server subscribes to new events before the first read, so an append that
  lands during that call is not lost. A device revoked while a long-poll is
  waiting is re-checked when the call wakes and then gets `401`. Until `ready`
  is true the endpoint returns `503 unavailable` with `Retry-After`.
- `limit`: 1..=1000, default 500.

Response `{"epoch","events":[…],"next_cursor","has_more","reset"}`:

- Normal: `events` have `seq > cursor`, ascending; `next_cursor` is the last
  returned `seq` (or `cursor` if none); `has_more` means call again immediately.
- `reset: true`: the client's state cannot be continued (fresh client, `epoch`
  mismatch, or `cursor` older than the retained log). `events` is empty and
  `next_cursor` is the current head. The client MUST discard its cache,
  re-fetch `/v1/chats` (messages on demand), store `epoch`, and continue from
  `next_cursor`. Because events are idempotent upserts, re-applying events that
  overlap the snapshot is harmless.

The server retains at least the last 7 days or 100,000 events. Events are
applied strictly in `seq` order; applying an event twice must be safe.

### `POST /v1/messages`
Body `{"client_id":"<uuid>","chat_guid":"…","text":"hi"}` or with `"to":"+1555…"`
instead of `chat_guid` (exactly one). Returns `202` with an OutboxItem
(`queued`). **Idempotent on `client_id`**: re-posting the same `client_id` with
the same requested body returns the existing item (`200`); with a different
body `409`. The comparison uses the requested `text` and the requested target
(`chat_guid` or `to`), not a `chat_guid` the server resolved from `to`. A retry
after that send created the chat is still the same body. `text`, `chat_guid`,
`to`, and `client_id` must not contain NUL bytes (`400`).
Progress is observable through `outbox.update` events in `/v1/sync` or by
`GET /v1/outbox/{client_id}`. The resulting message arrives as a
`message.upsert` with `client_id` set.
Limits: `text` ≤ 16 KiB. `text` must be non-empty unless `attachment_id`
(from `POST /v1/attachments`) is set; then `text` may be empty.

Optional `send_at_ms` (positive Unix epoch ms) schedules delivery on the Mac.
Idempotency compares `send_at_ms` as well as `text` and target. Past or omitted
`send_at_ms` means send as soon as the outbox worker runs (after any
`agent_pending` approval).

### `GET /v1/outbox/{client_id}`
Current OutboxItem, or `404`.

### `GET /v1/search?q=&limit=`
Authenticated. Substring/fuzzy search across cached message text. An empty or
omitted `q` returns `hits: []`. `limit` is 1..=100 (default 50). Response
`{"query","hits":[{"chat_guid","message_guid","sent_ms","chat_title","snippet","score"}]}`.
Until `ready` is true this endpoint returns `503 unavailable`.

### `GET /v1/marks`
Authenticated (`read`). The full spam/blocked contact list. Handles are
normalized (email lowercased, phone `+` and digits). Response
`{"marks":[{"handle","status","updated_ms"}]}`. `status` is `spam` or
`blocked`. These rows survive a cache rebuild. A sync `reset` does not replay
old events, so clients MUST refetch this list after `reset: true`.

### `PUT /v1/marks`
Authenticated, scope `marks` (full trust; agents get `403`). Body
`{"handle":"+1555…","status":"spam"|"blocked"|"clear"}`. The server normalizes
`handle` and rejects one that is not an email or phone (`400`). Success is the
stored mark (`status` may be `clear`) with server `updated_ms`. The same change
is appended as a `contact.mark` event. This does not report the sender to Apple
or add them to macOS Blocked Contacts.

### `POST /v1/attachments`
Authenticated. Body is the raw file (max 25 MiB). Optional header
`X-Filename` (default `upload.bin`). Success is `200`
`{"id","name","size"}`. Send the file with `POST /v1/messages` and
`attachment_id` set to `id`. Empty body or a larger file is `400`.

### `GET /v1/attachments/{id}`
Authenticated. Streams the file (`Content-Type` from Messages, or
`application/octet-stream`, and `Content-Disposition: attachment`). Optional
query `message=<message guid>` resolves a stale id from that message's current
attachment rows. An unknown id, a missing file, or a path outside the
attachments root is `404`. Unreadable chat.db is `503`.

### `GET /v1/capabilities`
No auth required for the public form: `protocol`, `name`, `server_id`,
`pairing_open`, `authenticated: false`, and `features`. A valid token sets
`authenticated: true` and adds `scopes`, the same `features` map, `limits`,
and `cli`.

`features` (public and authenticated; false means not implemented):
`send.text`, `send.attachment`, `sync.longpoll`, `search`, `attachments`,
`pairing`, `agent.pending_send`, and `marks` are true. `mark_read` and
`reactions.send` are false.

`scopes` come from the device token. A missing or empty list (devices paired
before per-token scopes) is full trust: `read`, `search`, `send`,
`send_attachment`, `device_admin`, `send_pending`, and `marks`. Agent pairing can be
limited to `read`, `search`, and `send_pending`. `marks` is full trust only
(devices paired before that scope existed still receive it when their stored
list is the previous full-trust set). `send_pending` covers
`require_approval` sends and the `/v1/agent/pending/*` approve/reject routes.

`limits`: `text_bytes` 16384, `attachment_bytes` 26214400 (25 MiB),
`search_limit_max` 100. `cli`: `binary` `tm`, `capabilities_command`
`tm capabilities --json`.

A missing or invalid token is the public form, not `401`.

### `GET /v1/help`
No auth. Static JSON cookbook: `title`, `auth` (header placeholder `tm_…`,
config path `~/.config/tm/config.toml`, env `TM_SERVER`, `TM_TOKEN`,
`TM_CONFIG_DIR`, `TM_DATA_DIR`), `prefer` `"cli"`, a `cli` note, `http`
entries (`method`, `path`, `summary`, `example` using `$TM_SERVER` and
`$TM_TOKEN`), `workflows` (`answer_question_about_a_thread`, and `send` with
`careful: true`), `safety` (`never_print_token`, `prefer_not_silent_send`),
`exit_codes`, and `openapi` (`/v1/openapi.json`). The body never contains a
real token.

### Agent pending sends
`POST /v1/messages` accepts optional `require_approval: true`. The outbox item
stays `agent_pending` until a human Approves in tm / tm-gui or the client calls
`POST /v1/agent/pending/{client_id}/approve` (queued) or `…/reject` (failed).
`GET /v1/agent/pending` lists pending items. Prefer `tm send --pending`.

### Reserved (return `501 not_implemented`)
`POST /v1/chats/{guid}/read`.

## 4. Client algorithm (reference)

```
state: epoch?, cursor, cache
loop:
  r = GET /v1/sync?cursor=cursor&epoch=epoch&wait=25
  if r.reset:  drop cache; fetch all chats; fetch GET /v1/marks; epoch=r.epoch; cursor=r.next_cursor
  else:        apply each event in order; cursor=r.next_cursor; epoch=r.epoch
  on network error: back off 1s,2s,4s… (max 30s) and retry with the SAME cursor
send(text):
  client_id = uuid(); show pending bubble keyed by client_id
  POST /v1/messages (retry freely with the same client_id)
  on outbox.update(confirmed) / message.upsert with client_id: replace bubble
```

## 5. Pairing links

`tm://host[:port][?code=XXXX-XXXX]`; `tms://` is the same over TLS. The link
contains only a short-lived, single-use pairing code, never a token.
Default port is `7878`. The server advertises itself over mDNS as
`_tmd._tcp` (TXT: `v=1`, `name=…`, `id=<server_id>`).

## 6. Server-side notes (non-normative)

Chat/message IDs are Messages GUIDs; the server keeps its own cache and event
log so clients are insulated from chat.db schema changes and rowid reuse. The
`epoch` changes whenever the cache is rebuilt or chat.db is replaced, forcing
clients to resnapshot.
