#!/bin/sh
# Install the latest aic and start it (macOS and Linux):
#
#   curl -fsSL https://github.com/geekofycoder/ai-usage-collector/releases/latest/download/install.sh | sh
#
# Puts aic in ~/.local/bin. Run the same line again any time: it updates aic first.
set -eu

REPO="geekofycoder/ai-usage-collector"
BASE="https://github.com/$REPO/releases/latest/download"
DIR="$HOME/.local/bin"

case "$(uname -s)" in
  Darwin) FILE=aic-macos ;;
  Linux)
    case "$(uname -m)" in
      x86_64 | amd64) FILE=aic-linux ;;
      *) echo "aic: this Linux computer ($(uname -m)) is not supported yet." >&2; exit 1 ;;
    esac
    ;;
  *) echo "aic: on Windows, download aic.exe from https://github.com/$REPO/releases/latest" >&2; exit 1 ;;
esac

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

echo "Downloading aic…"
curl -fsSL "$BASE/$FILE" -o "$TMP/aic"
curl -fsSL "$BASE/SHA256SUMS" -o "$TMP/SHA256SUMS"

# Check the download against the published checksum.
want=$(awk -v f="$FILE" '$2 == f { print $1 }' "$TMP/SHA256SUMS")
if command -v sha256sum >/dev/null 2>&1; then
  got=$(sha256sum "$TMP/aic" | awk '{ print $1 }')
else
  got=$(shasum -a 256 "$TMP/aic" | awk '{ print $1 }')
fi
if [ -z "$want" ] || [ "$want" != "$got" ]; then
  echo "aic: the download didn't match its checksum. Please try again." >&2
  exit 1
fi

mkdir -p "$DIR"
chmod +x "$TMP/aic"
mv "$TMP/aic" "$DIR/aic"

case ":$PATH:" in
  *":$DIR:"*) next="type: aic" ;;
  *) next="run the same line again (it also updates aic)" ;;
esac
echo "Installed aic in ~/.local/bin. Next time, $next"
echo

# Start it. Under `curl | sh` the keyboard isn't connected to aic, so connect this terminal
# by its real device name (macOS can't read keys through the generic /dev/tty).
term=$(tty <&2 2>/dev/null || true)
case "$term" in
  /dev/*) exec "$DIR/aic" <"$term" ;;
esac
echo "Start it with: $DIR/aic"
