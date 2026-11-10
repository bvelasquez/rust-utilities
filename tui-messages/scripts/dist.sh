#!/usr/bin/env bash
# Build release binaries and package dist/tm-<version>-<os>-<arch>.tar.gz (+ .sha256).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

TARGET=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --target)
      TARGET="${2:?--target requires a triple}"
      shift 2
      ;;
    -h | --help)
      echo "usage: $0 [--target <triple>]"
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

VERSION="$(
  cargo metadata --no-deps --format-version 1 --manifest-path Cargo.toml \
    | python3 -c 'import json,sys; p=json.load(sys.stdin)["packages"]; print(next(x["version"] for x in p if x["name"]=="tm-tui"))'
)"

OS="$(uname -s | tr '[:upper:]' '[:lower:]')"
case "$OS" in
  darwin) OS=macos ;;
esac
ARCH="$(uname -m)"
case "$ARCH" in
  x86_64) ARCH=amd64 ;;
  aarch64 | arm64) ARCH=arm64 ;;
esac

BUILD_ARGS=(build --release -p tm-tui)
if [[ "$(uname -s)" == "Darwin" ]]; then
  BUILD_ARGS+=(-p tm-server)
fi
if [[ -n "$TARGET" ]]; then
  BUILD_ARGS+=(--target "$TARGET")
fi

echo "building: cargo ${BUILD_ARGS[*]}"
cargo "${BUILD_ARGS[@]}"

if [[ -n "$TARGET" ]]; then
  BIN_DIR="target/${TARGET}/release"
else
  BIN_DIR="target/release"
fi

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/tm-dist.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT

cp "$BIN_DIR/tm" "$STAGE/tm"
chmod 755 "$STAGE/tm"
if [[ -f "$BIN_DIR/tmd" ]]; then
  cp "$BIN_DIR/tmd" "$STAGE/tmd"
  chmod 755 "$STAGE/tmd"
fi
cp README.md LICENSE "$STAGE/"

mkdir -p dist
ARCHIVE="dist/tm-${VERSION}-${OS}-${ARCH}.tar.gz"
tar -czf "$ARCHIVE" -C "$STAGE" .
(
  cd dist
  shasum -a 256 "$(basename "$ARCHIVE")" >"$(basename "$ARCHIVE").sha256"
)

echo "artifacts:"
echo "  $ARCHIVE"
echo "  ${ARCHIVE}.sha256"
ls -lh "$ARCHIVE" "${ARCHIVE}.sha256"
