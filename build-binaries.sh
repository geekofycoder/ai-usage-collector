#!/usr/bin/env bash
# Build distributable aic binaries for Windows, macOS (Apple Silicon + Intel) and Linux into dist/.
# Run on macOS; Apple's SDK is required to link the macOS binaries.
set -euo pipefail
cd "$(dirname "$0")"

if [[ "$(uname -s)" != Darwin ]]; then
  echo "just build must run on macOS to link the macOS binaries." >&2
  exit 1
fi

for tool in cargo lipo x86_64-w64-mingw32-gcc cargo-zigbuild; do
  command -v "$tool" >/dev/null || {
    echo "Missing $tool. See README.md for build prerequisites." >&2
    exit 1
  }
done

if [[ -z "${AIC_SERVER_URL:-}" || -z "${AIC_UPLOAD_KEY:-}" ]]; then
  echo "warning: AIC_SERVER_URL / AIC_UPLOAD_KEY not set — these binaries cannot upload (export still works)." >&2
fi

mkdir -p dist

echo "== macOS (universal)"
cargo build --release --target aarch64-apple-darwin
cargo build --release --target x86_64-apple-darwin
lipo -create -output dist/aic-macos \
  target/aarch64-apple-darwin/release/aic target/x86_64-apple-darwin/release/aic
codesign --force --sign - dist/aic-macos

echo "== Windows x64"
cargo build --release --target x86_64-pc-windows-gnu
cp target/x86_64-pc-windows-gnu/release/aic.exe dist/aic.exe

echo "== Linux x64 (glibc 2.17+)"
cargo zigbuild --release --target x86_64-unknown-linux-gnu.2.17
cp target/x86_64-unknown-linux-gnu/release/aic dist/aic-linux

echo
ls -lh dist
file dist/aic.exe dist/aic-macos dist/aic-linux
