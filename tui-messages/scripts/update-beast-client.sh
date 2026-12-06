#!/usr/bin/env bash
# Sync this repo to beast-pc-linux, build a native Linux `tm`, install to ~/.local/bin.
#
# Usage (from repo root or anywhere):
#   ./scripts/update-beast-client.sh
#   make update-beast
#
# Overrides:
#   TM_BEAST_HOST   SSH host (default: beast-pc-linux)
#   TM_BEAST_DIR    Remote checkout path (default: ~/projects/utilities/tui-messages)
#   TM_BEAST_PREFIX Remote install dir (default: ~/.local/bin)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HOST="${TM_BEAST_HOST:-beast-pc-linux}"
REMOTE_DIR="${TM_BEAST_DIR:-projects/utilities/tui-messages}"
PREFIX="${TM_BEAST_PREFIX:-.local/bin}"

echo "==> rsync → ${HOST}:~/${REMOTE_DIR}"
rsync -az --delete \
  --exclude '.git/' \
  --exclude 'target/' \
  --exclude 'dist/' \
  --exclude '*.app/' \
  --exclude '.DS_Store' \
  --exclude 'agent-transcripts/' \
  "${ROOT}/" "${HOST}:~/${REMOTE_DIR}/"

FORCE="${TM_BEAST_FORCE:-0}"

echo "==> remote build + install (${HOST})"
# Expand paths on the remote so install lands under that user’s home.
ssh -o BatchMode=yes "${HOST}" bash -s -- "${REMOTE_DIR}" "${PREFIX}" "${FORCE}" <<'EOF'
set -euo pipefail
REMOTE_DIR="$1"
PREFIX="$2"
FORCE="$3"

if [[ -f "$HOME/.cargo/env" ]]; then
  # shellcheck source=/dev/null
  source "$HOME/.cargo/env"
fi
if ! command -v cargo >/dev/null 2>&1; then
  echo "error: cargo not found on remote (install rustup first)" >&2
  exit 1
fi

cd "$HOME/${REMOTE_DIR}"
BIN="$HOME/${PREFIX}/tm"
OLD_HASH=""
if [[ -x "$BIN" ]]; then
  OLD_HASH="$(sha256sum "$BIN" | awk '{print $1}')"
fi

echo "    rustc $(rustc --version)"
if [[ "$FORCE" == "1" ]]; then
  echo "    forcing rebuild (TM_BEAST_FORCE=1)…"
  cargo clean -p tm-tui -p tm-client -p tm-proto
fi
echo "    building tm-tui (release)…"
cargo build --release -p tm-tui

install -d "$HOME/${PREFIX}"
install -m 0755 target/release/tm "$BIN"

NEW_HASH="$(sha256sum "$BIN" | awk '{print $1}')"
echo "    installed: $(ls -lh "$BIN" | awk '{print $5, $9}')"
file "$BIN"
if [[ -n "$OLD_HASH" && "$OLD_HASH" == "$NEW_HASH" ]]; then
  echo "    binary unchanged (sha256 ${NEW_HASH:0:12}…)"
else
  echo "    binary updated (sha256 ${NEW_HASH:0:12}…)"
fi
# Non-interactive ssh often lacks ~/.local/bin on PATH.
if ! command -v tm >/dev/null 2>&1; then
  echo "    note: ensure \$HOME/${PREFIX} is on PATH in interactive shells"
fi
"$BIN" --help >/dev/null
echo "    ok: tm help runs"
EOF

echo "==> done. On ${HOST}: ~/.local/bin/tm   (or: make update-beast)"
