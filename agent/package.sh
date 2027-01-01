#!/bin/sh
# Build the agent for other PCs, and pack it with its installer.
#
# Needs uv. Built for an old C library (glibc 2.28), so it runs on any Linux since about 2018:
# Debian 10, Ubuntu 20.04, Red Hat 8 and everything newer.
set -eu

target=x86_64-unknown-linux-gnu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)

uv run --no-project --with cargo-zigbuild==0.25.1 --with ziglang==0.17.1 \
    cargo-zigbuild zigbuild --release --locked --package argus-agent --target "$target.2.28"

name=argus-agent-$version
folder=target/dist/$name
rm -rf "$folder"
mkdir -p "$folder"
cp -r "target/$target/release/argus-agent" agent/packaging/* desktop/gnome/argus@* "$folder/"

archive=target/dist/$name-x86_64.tar.gz
tar -czf "$archive" -C target/dist "$name"
echo "Ready to copy: $archive"
