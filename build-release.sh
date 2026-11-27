#!/usr/bin/env bash
# Build aic for Windows, macOS (Apple Silicon + Intel in one file) and Linux into dist/.
#
#   AIC_SERVER_URL=https://aic.example.com \
#   AIC_UPLOAD_KEY=<the Worker's UPLOAD_KEY> \
#   AIC_EMAIL_DOMAIN=company.com \            # optional: only accept this email domain
#   ./build-release.sh
#
# Needs (macOS, one time): rustup targets x86_64-apple-darwin x86_64-pc-windows-gnu
# x86_64-unknown-linux-gnu, `brew install mingw-w64 zig`, `cargo install cargo-zigbuild`.
set -euo pipefail
cd "$(dirname "$0")"

if [[ -z "${AIC_SERVER_URL:-}" || -z "${AIC_UPLOAD_KEY:-}" ]]; then
  echo "warning: AIC_SERVER_URL / AIC_UPLOAD_KEY not set — these binaries cannot upload (export still works)." >&2
fi

rm -rf dist && mkdir dist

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

(cd dist && shasum -a 256 aic.exe aic-macos aic-linux > SHA256SUMS)
echo
ls -lh dist
file dist/aic.exe dist/aic-macos dist/aic-linux
