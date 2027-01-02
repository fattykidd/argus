#!/bin/sh
# Install or update the Briareos agent, from the archive of package.sh, or from the project after:
#   cargo build --release -p briareos-agent
set -eu

here=$(cd "$(dirname "$0")" && pwd)
binary="$here/briareos-agent"
[ -e "$binary" ] || binary="$here/../../target/release/briareos-agent"

[ "$(id -u)" -eq 0 ] || { echo "Run this with sudo." >&2; exit 1; }
[ -x "$binary" ] || { echo "Build it first: cargo build --release -p briareos-agent" >&2; exit 1; }

# A user of its own, which can't log in
id briareos >/dev/null 2>&1 || useradd --system --user-group --no-create-home --home-dir /var/lib/briareos --shell /usr/sbin/nologin briareos

# Only the first time: an update keeps the settings and the token
first=no
[ -e /var/lib/briareos/token.sha256 ] || first=yes

install -m 755 "$binary" /usr/local/bin/briareos-agent
install -d -m 755 /etc/briareos
install -d -m 700 -o briareos -g briareos /var/lib/briareos
[ -e /etc/briareos/agent.toml ] || install -m 644 "$here/agent.toml" /etc/briareos/agent.toml
install -m 644 "$here/briareos-agent.service" "$here/briareos-containers.service" /etc/systemd/system/
install -d -m 755 /etc/systemd/user
install -m 644 "$here/briareos-apps.service" /etc/systemd/user/
# The extensions for the desktops that need one
for desktop in gnome cinnamon; do
    share=/usr/share/cinnamon
    [ "$desktop" = cinnamon ] || share=/usr/share/gnome-shell
    [ -d "$share" ] || continue
    extension=briareos@fattykidd.github.io
    source="$here/desktop/$desktop/$extension"
    [ -d "$source" ] || source="$here/../../desktop/$desktop/$extension"
    install -d -m 755 "$share/extensions/$extension"
    install -m 644 "$source"/* "$share/extensions/$extension/"
done
if [ -d /usr/share/kwin ]; then
    install -d -m 755 /usr/local/share/applications
    install -m 644 "$here/briareos-agent.desktop" /usr/local/share/applications/
fi
# Leave the folder's own permissions alone if it's there
[ -d /etc/polkit-1/rules.d ] || install -d -m 755 /etc/polkit-1/rules.d
install -m 644 "$here/50-briareos.rules" /etc/polkit-1/rules.d/50-briareos.rules

systemctl daemon-reload
systemctl enable briareos-agent

if [ "$first" = yes ]; then
    pairing=$(runuser -u briareos -- /usr/local/bin/briareos-agent setup)
    # Not a reason to stop: it can be run again at any time
    /usr/local/bin/briareos-agent configure || true
fi
systemctl restart briareos-agent
systemctl try-restart briareos-containers
# The apps helper runs as the person in the settings, if there is one
person=$(sed -n 's/^desktop_user = "\(.*\)"$/\1/p' /etc/briareos/agent.toml)
if [ -n "$person" ]; then
    systemctl --user --machine="$person@.host" daemon-reload || true
    systemctl --user --machine="$person@.host" try-restart briareos-apps || true
fi

echo "The Briareos agent is running."
if [ "$first" = yes ]; then
    echo "$pairing"
fi
echo "To change what a Remote may do here: sudo /usr/local/bin/briareos-agent configure"
