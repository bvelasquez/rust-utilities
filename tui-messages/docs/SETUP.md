# Setup guide

Step-by-step host and client setup for `tmd` / `tm`. For protocol details see [PROTOCOL.md](PROTOCOL.md).

## Prerequisites

- **Mac server:** macOS with Messages signed in, Rust toolchain to build (or use a release tarball from `make dist`).
- **Client:** any machine with network path to the Mac (`tm` binary; `tmd` is macOS-only).
- **Recommended:** [Tailscale](https://tailscale.com) on Mac and clients.

## 1. Build and install (Mac)

```bash
cd tui-messages
make install
```

Installs `~/.local/bin/tmd` and `~/.local/bin/tm` from `cargo build --release`. Ensure `~/.local/bin` is on your `PATH`.

## 2. Host setup (`tmd setup`)

```bash
tmd setup
```

### What each step does

| Step | Action |
|---|---|
| Binary | Copy current `tmd` to `~/.local/bin/tmd`, `chmod 755`, ad-hoc `codesign` on macOS |
| Network | Compute binds and pairing hostname (Tailscale DNS/IP preferred) |
| LaunchAgent | Plist at `~/Library/LaunchAgents/com.tui-messages.tmd.plist`, label `com.tui-messages.tmd`, logs to `~/Library/Application Support/tmd/tmd.log` |
| Daemon wait | Poll `http://127.0.0.1:<port>/v1/info` for up to 20 seconds |
| Permissions | Poll `health.json` until ingest + automation probes succeed (or 180s timeout) |
| Pairing | Create one pairing code; print `tm connect '…'`, expiry, QR |

### Flags

| Flag | Meaning |
|---|---|
| `--tailscale-serve` | Run `tailscale serve --bg --https=443 http://127.0.0.1:<port>`; pairing uses `tms://` and port 443 |
| `--lan` | Bind `0.0.0.0` as well; **unencrypted** HTTP on your LAN |
| `--yes` | Skip the interactive “bind LAN?” prompt when Tailscale is absent |
| `--no-agent` | Do not install LaunchAgent; prints `tmd serve --port … --bind …` for foreground use |
| `--json` | Machine-readable summary (checks + pairing object) |

If Tailscale is not running and you did not pass `--lan`, setup still works locally but warns that remote clients cannot connect until Tailscale or `--lan`.

### Permission walkthrough (no screenshots)

macOS ties **Full Disk Access** and **Automation** to the **exact binary path**. Use `~/.local/bin/tmd`, not a `target/release/tmd` build path.

1. **Full Disk Access (required for sync)**  
   - While setup runs, you may see `WAITING  Full Disk Access`.  
   - System Settings opens **Privacy & Security → Full Disk Access**; Finder may reveal `~/.local/bin/tmd`.  
   - Click **+** if needed, add `~/.local/bin/tmd`, enable the toggle.  
   - After ~30s setup may `launchctl kickstart` the agent once to pick up the grant.  
   - Success: `health.json` → `ingest.ok: true` → `PASS  Permissions`.

2. **Automation (required for send)**  
   - `WAITING  Automation` → Settings opens **Privacy & Security → Automation**.  
   - Enable **Messages** under **tmd** (or approve the prompt when it appears).  
   - Success: `automation.ok: true`.

3. **Contacts (optional)**  
   - If `contacts.ok` is false, names fall back to handles.  
   - Grant **Contacts** to `tmd`, or rely on Full Disk Access for AddressBook (see spike notes).

To verify later: `tmd doctor`, `tmd status`, or read `~/Library/Application Support/tmd/health.json`.

### Pairing the first client

On the client:

```bash
tm connect 'tm://your-mac.tailnet.ts.net:7878?code=XXXX-XXXX'
tm
```

Code expires in **10 minutes** and works **once**. `tm connect` without arguments runs discovery / prompts.

## 3. Manual server mode (`tmd serve`)

For debugging or without LaunchAgent:

```bash
tmd setup --no-agent    # prints the exact serve command
# or:
tmd serve --port 7878 --bind 127.0.0.1 --bind 100.x.x.x --data-dir ~/Library/Application\ Support/tmd
```

Environment:

| Variable | Purpose |
|---|---|
| `TMD_DATA_DIR` | Database and logs directory |
| `TMD_CHAT_DB` | Override Messages DB path (tests) |
| `TMD_SENDER=dry-run` | Do not send real messages (tests) |
| `TMD_SERVER_NAME` | Advertised server name |

## 4. Additional devices

On the Mac:

```bash
tmd pair              # new code + link
tmd pair --name laptop
```

Each device pairs independently; tokens are listed in `tmd devices`.

## 5. Revoke a lost laptop

On the Mac:

```bash
tmd devices
tmd devices revoke <device_id>    # full UUID or unique prefix
```

Revoked devices get `401` on the next API call; run `tm connect` with a fresh code on that machine.

Devices can also call `DELETE /v1/devices/{id}` with their own token (self-revoke).

## 6. Upgrading

```bash
cd tui-messages
make install
tmd setup            # refresh ~/.local/bin/tmd, restart agent, re-check permissions
```

If the binary changed, macOS may reset TCC prompts — grant FDA and Automation again for `~/.local/bin/tmd`.

## 7. Uninstall

```bash
tmd uninstall                  # stop agent, remove plist; keeps binary and data
tmd uninstall --purge          # also delete ~/Library/Application Support/tmd (interactive confirm)
TMD_ASSUME_YES=1 tmd uninstall --purge --json   # non-interactive purge
```

`make uninstall` only removes `~/.local/bin/tmd` and `~/.local/bin/tm`.

## 8. Client config

| Path | Content |
|---|---|
| `~/.config/tm/config.toml` | `server_url`, `token`, optional `token_cmd`, names |
| Client cache | under `TM_DATA_DIR` or XDG data dir `tm/` |

Overrides: `TM_SERVER`, `TM_TOKEN`, `TM_CONFIG_DIR`, `TM_DATA_DIR`.

`tm doctor` checks reachability, token, and protocol version.

## 9. Operational commands

```bash
tmd status          # agent, HTTP, health snapshot, device count
tmd logs            # last 100 lines
tmd logs -f         # follow
tmd doctor          # full checklist; exit 1 on failure
```

## 10. Release tarball

On the build host (macOS includes both binaries):

```bash
make dist
# dist/tm-<version>-<os>-<arch>.tar.gz (+ .sha256)
```

Extract, place `tm` / `tmd` on `PATH`, then run `tmd setup` on the Mac.
