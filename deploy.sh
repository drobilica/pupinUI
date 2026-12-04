#!/usr/bin/env bash
# Build pupinUI for the CardputerZero and copy it to the device over SSH.
#
#   ./deploy.sh                  build + install to /usr/local/bin on $PUPINUI_HOST or .pupinui-host
#   PUPINUI_HOST=user@<device-ip> ./deploy.sh
#
# A static arm64 binary linked with Rust's bundled lld: only
# `rustup target add aarch64-unknown-linux-musl` is needed, no cross toolchain.
set -euo pipefail

HOST="${PUPINUI_HOST:-$(head -1 .pupinui-host 2>/dev/null || true)}"
if [ -z "$HOST" ]; then
  echo "set PUPINUI_HOST=user@<device-ip> or put it in .pupinui-host" >&2
  exit 1
fi
TARGET=aarch64-unknown-linux-musl
cd "$(dirname "$0")"

cargo build --release --target "$TARGET" --no-default-features -p pupinui
BIN="target/$TARGET/release/pupinui"
scp -q "$BIN" "$HOST:/tmp/pupinui.new"
ssh "$HOST" "sudo install -m 0755 /tmp/pupinui.new /usr/local/bin/pupinui && rm -f /tmp/pupinui.new"
echo "installed $(stat -c %s "$BIN") bytes on $HOST"
