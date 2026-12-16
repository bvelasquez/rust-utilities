# tui-messages

## Who it's for

Barry (and similar power users) who keep Messages signed in on a Mac but live on Linux, remote shells, or a second machine. They want a fast, private, self-hosted remote iMessage client — not another cloud chat product.

## Jobs to be done

- Triage the inbox quickly: who is waiting on me, what I promised, what went cold
- Read and send iMessage/SMS from Linux with the same sync brain in terminal (`tm`) and desktop (`tm-gui`)
- Use optional local AI (BYO key) for briefs, Feel, coach follow-ups, reply chips, draft critique, Me/Them facts — without uploading life to a chat SaaS
- Let coding agents read threads and queue sends **only with permission** (CLI/HTTP + approve), never silent full-power by default
- Hide noise (OTP heuristics + manual marks) and pin favorites
- Keep AI drafts sounding like the user’s real typed tone

## Constraints

- Operate-mode UI: scanability and known patterns over marketing chrome
- Telegram-inspired visual system (`telegram-dark` default); theme tokens only
- Shared state in `tm-shell` so TUI and GUI stay aligned
- Message bodies stay on the Mac (`tmd`); Tailscale is the recommended transport
- No MCP; agents use `tm … --json` / HTTP discovered via `/v1/help` and `/v1/capabilities`
- Impeccable: refinement of incumbent look, not a redesign
