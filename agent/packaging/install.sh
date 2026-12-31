#!/bin/sh
# Install or update the Argus agent. Run from the project folder, after:
#   cargo build --release
set -eu

here=$(cd "$(dirname "$0")" && pwd)
binary="$here/../../target/release/argus-agent"

[ "$(id -u)" -eq 0 ] || { echo "Run this with sudo." >&2; exit 1; }
[ -x "$binary" ] || { echo "Build it first: cargo build --release" >&2; exit 1; }

# A user of its own, which can't log in
id argus >/dev/null 2>&1 || useradd --system --user-group --no-create-home --home-dir /var/lib/argus --shell /usr/sbin/nologin argus

install -m 755 "$binary" /usr/local/bin/argus-agent
install -d -m 755 /etc/argus
install -d -m 700 -o argus -g argus /var/lib/argus
[ -e /etc/argus/agent.toml ] || install -m 644 "$here/agent.toml" /etc/argus/agent.toml
install -m 644 "$here/argus-agent.service" /etc/systemd/system/argus-agent.service
install -d -m 755 /etc/polkit-1/rules.d
install -m 644 "$here/50-argus.rules" /etc/polkit-1/rules.d/50-argus.rules

# Only the first time: an update keeps the token
[ -e /var/lib/argus/token.sha256 ] || runuser -u argus -- /usr/local/bin/argus-agent setup

systemctl daemon-reload
systemctl enable argus-agent
systemctl restart argus-agent
echo "The Argus agent is running."
