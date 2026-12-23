#!/usr/bin/env bash
# Build an SDK wheel that has RealtimeChannel, until 0.36.0 is on PyPI.
#
# The SDK's own scripts edit files in place, so this works in a throwaway copy
# made with `git archive` and never writes to the checkout.
#
#   scripts/build-sdk-wheel.sh [sdk-checkout or .tar] [commit]
#
# The wheel lands in vendor/. Windows: run this from Git Bash on the PC.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SDK="${1:-$HOME/projects/offline/offline-protocol-sdk}"
COMMIT="${2:-e287f8bf}"
VERSION="${HOPDESK_SDK_VERSION:-0.36.0-rc.1}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) PLATFORM=macos-arm64 TARGET=aarch64-apple-darwin LIB=liboffline_protocol_uniffi.dylib ;;
  MINGW*-x86_64|MSYS*-x86_64) PLATFORM=windows-x86_64 TARGET=x86_64-pc-windows-msvc LIB=offline_protocol_uniffi.dll ;;
  *) echo "no wheel recipe for $(uname -s) $(uname -m)" >&2; exit 1 ;;
esac

if [ -f "$SDK" ]; then  # an archive made elsewhere, for a PC with no checkout
  tar -xf "$SDK" -C "$WORK"
else
  git -C "$SDK" archive --format=tar "$COMMIT" | tar -xf - -C "$WORK"
fi

# build-wheel.sh calls `python`, and needs build and wheel.
python3 -m venv "$WORK/.venv" 2>/dev/null || python -m venv "$WORK/.venv"
if [ -d "$WORK/.venv/Scripts" ]; then PATH="$WORK/.venv/Scripts:$PATH"; else PATH="$WORK/.venv/bin:$PATH"; fi
export PATH
python -m pip install -q build wheel "setuptools>=77"

if [ "$PLATFORM" = windows-x86_64 ]; then
  # The generated bindings are in the SDK's repository and are the same on
  # every system, so Windows needs only the library, and none of the binding
  # generators that build-desktop.sh asks for.
  (cd "$WORK" && cargo build --release --locked --target "$TARGET" \
    --package offline-protocol-uniffi --features webrtc-direct)
else
  bash "$WORK/bindings/python/scripts/build-desktop.sh" --target "$TARGET"
fi
bash "$WORK/bindings/python/scripts/build-wheel.sh" "$PLATFORM" \
  "$WORK/target/$TARGET/release/$LIB" "$VERSION"

mkdir -p "$ROOT/vendor"
cp "$WORK"/bindings/python/dist/*.whl "$ROOT/vendor/"
ls -l "$ROOT/vendor"
