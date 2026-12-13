#!/usr/bin/env bash
# Pull latest utilities on the Mac and run `make install-mac` (tmd + LaunchAgent).
#
# Usage (from repo root or anywhere):
#   ./scripts/update-mac-server.sh
#   make update-mac
#
# Overrides:
#   TM_MAC_HOST         SSH host (default: macbook)
#   TM_MAC_UTILITIES    Remote path under $HOME (default: projects/utilities)
#   TM_MAC_BRANCH       Branch to ff-only pull (default: main)
set -euo pipefail

HOST="${TM_MAC_HOST:-macbook}"
REMOTE_UTILITIES="${TM_MAC_UTILITIES:-projects/utilities}"
BRANCH="${TM_MAC_BRANCH:-main}"

echo "==> ssh ${HOST}:~/${REMOTE_UTILITIES}  (git pull --ff-only ${BRANCH} → make install-mac)"
ssh -o BatchMode=yes "${HOST}" bash -s -- "${REMOTE_UTILITIES}" "${BRANCH}" <<'EOF'
set -euo pipefail
REMOTE_UTILITIES="$1"
BRANCH="$2"

if [[ -f "$HOME/.cargo/env" ]]; then
  # shellcheck source=/dev/null
  source "$HOME/.cargo/env"
fi
if ! command -v cargo >/dev/null 2>&1; then
  echo "error: cargo not found on ${HOSTNAME:-mac} (install rustup first)" >&2
  exit 1
fi

cd "$HOME/${REMOTE_UTILITIES}"
if [[ ! -f tui-messages/Makefile ]]; then
  echo "error: missing tui-messages/Makefile under ~/${REMOTE_UTILITIES}" >&2
  exit 1
fi

echo "    before: $(git rev-parse --short HEAD) ($(git status -sb | head -1))"
git fetch origin "${BRANCH}"
git pull --ff-only origin "${BRANCH}"
echo "    after:  $(git rev-parse --short HEAD)"

cd tui-messages
make install-mac
EOF

echo "==> done. On ${HOST}: tmd via /Applications/tmd.app (re-toggle FDA if doctor fails)"
