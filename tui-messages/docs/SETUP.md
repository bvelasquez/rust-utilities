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
tmd setup
```

`make install` builds release binaries into `~/.local/bin/`. On macOS, **`tmd setup` is required** — it installs the real daemon as **`/Applications/tmd.app`** (Full Disk Access lists `.app` bundles reliably; bare CLI tools often disappear from the FDA list), codesigns with a stable identity when available, writes a `~/.local/bin/tmd` shim → the app binary, and installs the LaunchAgent.

Ensure `~/.local/bin` is on your `PATH`.

## 2. Host setup (`tmd setup`)

```bash
tmd setup
```

### What each step does

| Step | Action |
|---|---|
| Binary | Install `/Applications/tmd.app` (stable FDA path), codesign (Developer ID / Apple Development when available, else ad-hoc), symlink `~/.local/bin/tmd` → app binary |
| Network | Compute binds and pairing hostname (Tailscale DNS/IP preferred) |
| LaunchAgent | Plist at `~/Library/LaunchAgents/com.tui-messages.tmd.plist`, label `com.tui-messages.tmd`, runs `/Applications/tmd.app/Contents/MacOS/tmd`, logs to `~/Library/Application Support/tmd/tmd.log` |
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

macOS ties **Full Disk Access** and **Automation** to the **code-signed identity / app bundle**. Always grant **`/Applications/tmd.app`**, never `target/release/tmd` and preferably not a bare `~/.local/bin/tmd` copy (shim is fine for PATH; FDA must be the `.app`).

1. **Full Disk Access (required for sync)**  
   - While setup runs, you may see `WAITING  Full Disk Access`.  
   - System Settings opens **Privacy & Security → Full Disk Access**.  
   - Click **+** if needed, add **`/Applications/tmd.app`**, enable the toggle.  
   - After ~30s setup may `launchctl kickstart` the agent once to pick up the grant.  
   - Success: `health.json` → `ingest.ok: true` → `PASS  Permissions`.  
   - **Updates:** keep the same signing identity (Apple Development / Developer ID). Ad-hoc re-sign changes the cdhash and can revoke FDA until you toggle it again.

2. **Automation (required for send)**  
   - `WAITING  Automation` → Settings opens **Privacy & Security → Automation**.  
   - Enable **Messages** under **tmd** / `tmd.app` (or approve the prompt when it appears).  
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

**Mac host:**

```bash
cd tui-messages
make install
tmd setup            # refresh /Applications/tmd.app, restart agent, re-check permissions
```

If the signing identity changed (especially ad-hoc → new ad-hoc), macOS may drop FDA — re-enable **`/Applications/tmd.app`** in Full Disk Access, then `tmd doctor`.

### After a macOS update or reboot

1. Log in. Confirm the LaunchAgent, Tailscale, and Messages are signed in.
2. Run `tmd doctor`.
3. If Full Disk Access or Automation failed, re-grant **`/Applications/tmd.app`** and **Automation → Messages**.
4. If doctor reports an unsupported `chat.db` schema, upgrade `tmd` (`make install-mac` / soki-ci `install-mac`), then run doctor again.
5. Re-pair clients only if `auth.db` was purged. An OS update keeps device tokens.

Linux `tm doctor` warns when the Mac is reachable and `ready`, but authenticated `ingest.ok` is false.

**Linux client (beast-pc-linux, from this Mac):**

```bash
make update-beast    # rsync + remote cargo build --release -p tm-tui → ~/.local/bin/tm
```

Or any Linux box with Rust:

```bash
make install-client  # local: cargo build --release -p tm-tui → ~/.local/bin/tm
```

## 7. Uninstall

```bash
tmd uninstall                  # stop agent, remove plist; keeps binary and data
tmd uninstall --purge          # also delete ~/Library/Application Support/tmd (interactive confirm)
TMD_ASSUME_YES=1 tmd uninstall --purge --json   # non-interactive purge
```

`make uninstall` only removes `~/.local/bin/tmd` and `~/.local/bin/tm` (does not remove `/Applications/tmd.app`).

## 8. Client config

| Path | Content |
|---|---|
| `~/.config/tm/config.toml` | `server_url`, `token`, optional `token_cmd`, names |
| Client cache | under `TM_DATA_DIR` or XDG data dir `tm/` |

Overrides: `TM_SERVER`, `TM_TOKEN`, `TM_CONFIG_DIR`, `TM_DATA_DIR`.

`tm doctor` checks reachability, token, and protocol version. When the server is `ready` and authenticated ingest is down, it warns that the Mac cache is stale.

## 9. Operational commands

```bash
tmd status          # agent, HTTP, health snapshot, device count
tmd logs            # last 100 lines
tmd logs -f         # follow
tmd doctor          # full checklist; exit 1 on failure
make launch         # kickstart the tmd LaunchAgent after a permission change
```

## 10. Release tarball

On the build host (macOS includes both binaries; Linux builds `tm` only):

```bash
make dist
# dist/tm-<version>-<os>-<arch>.tar.gz (+ .sha256)
```

Extract, place `tm` / `tmd` on `PATH`, then run `tmd setup` on the Mac.

## 11. Making installs easier / more reliable (roadmap)

Pain we already hit in practice, and the durable fixes:

| Gap | Today | Better |
|---|---|---|
| macOS FDA drops after update | `/Applications/tmd.app` + stable Apple Development / Developer ID sign | Same, plus **Developer ID + notarized** release builds so FDA survives for strangers |
| Docs pointed at bare `~/.local/bin/tmd` | Fixed above — grant the `.app` | Keep SETUP/README in sync with `stable_app_path()` |
| Linux clients need a Rust toolchain | `make update-beast` (rsync + remote build) or `make install-client` | **CI release artifacts** (`tm-*-linux-amd64.tar.gz`) + one-liner install script |
| Cross-arch copy mistakes (Mach-O on Linux) | Script builds **on the target** | Also ship prebuilt multi-arch tarballs; `file` check in install script |
| Pairing / reconnect after reinstall | `tmd pair` + `tm connect` | Optional: keep device token across host upgrades; clearer `tm doctor` when daemon ingest is down vs HTTP up |

Immediate operator path for this repo: after client-visible changes, run **`make update-beast`** from the Mac.
