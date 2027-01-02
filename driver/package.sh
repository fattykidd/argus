#!/bin/sh
# Build the driver for the Remote, and pack it for Integrations > Install custom.
#
# Needs uv, and once: rustup target add aarch64-unknown-linux-musl
# The Remote has a different processor than a PC. Zig, which uv fetches, builds for it.
set -eu

target=${TARGET:-aarch64-unknown-linux-musl}
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)

uv run --no-project --with cargo-zigbuild==0.25.1 --with ziglang==0.17.1 \
    cargo-zigbuild zigbuild --release --locked --package briareos-driver --target "$target"

folder=target/dist/briareos
rm -rf "$folder"
mkdir -p "$folder/bin"
cp "target/$target/release/briareos-driver" "$folder/bin/driver"
sed "s/\"version\": \"\"/\"version\": \"$version\"/" driver/driver.json > "$folder/driver.json"
cp driver/briareos.jpg "$folder/"

archive=target/dist/briareos-$version-aarch64.tar.gz
tar -czf "$archive" -C "$folder" .
echo "Ready to install: $archive"
