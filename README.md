# Briareos

Check on and control Linux PCs from an Unfolded Circle Remote.

Briareos was a giant of Greek myth with fifty heads and a hundred hands, which is about what it takes to look after every
PC in the house at once.

- **Agent** (`agent/`): runs on each PC and answers the Remote.
- **Extensions** (`desktop/`): bring apps to the front on GNOME and Cinnamon, which let nobody else do that.
- **Driver** (`driver/`): runs on the Remote. It shows each PC with a status line and buttons.

What the agent can do so far:

| Request | What it does |
|---|---|
| `GET /v1/status` | Says the PC is on, for how long, and the address to wake it with |
| `POST /v1/power/sleep` | Puts it to sleep |
| `POST /v1/power/restart` | Restarts it, on the second press within 5 seconds |
| `POST /v1/power/power-off` | Turns it off, on the second press within 5 seconds |
| `GET /v1/containers` | Lists the Docker containers you allow: name, state and for how long |
| `POST /v1/containers/{name}/start` | Starts one |
| `POST /v1/containers/{name}/stop` | Stops one, on the second press within 5 seconds |
| `POST /v1/containers/{name}/restart` | Restarts one, on the second press within 5 seconds |
| `POST /v1/containers/{name}/update` | Updates one, on the second press within 5 seconds |
| `POST /v1/containers/check` | Looks for updates, without installing them |
| `GET /v1/apps` | Lists the apps you allow, and which ones are open |
| `POST /v1/apps/{id}/open` | Opens one, or brings it to the front. In front already? Then its next window |
| `POST /v1/desktop/windows/{next or previous}` | Goes to another window of the app in front |
| `POST /v1/desktop/close` | Closes the window in front, on the second press within 5 seconds |
| `POST /v1/desktop/keys/{key}` | Presses an arrow, Enter, Escape, Back, Tab, F6, Backspace or Find in the app in front |
| `POST /v1/desktop/mouse` | Moves the mouse, and clicks or scrolls in an app you allow |
| `GET /trackpad` | The page with the trackpad, for the Remote |
| `POST /v1/desktop/type` | Types a text in the app in front: `{"text": "hello"}` |

Everything except the status is off until you allow it, with `sudo /usr/local/bin/briareos-agent configure` on the PC.

## Security

- Every connection is encrypted. The Remote checks the certificate's fingerprint, so another PC can't pose as this one.
- Every request needs the secret token. The agent keeps only a hash of it.
- Only the addresses you allow get an answer.
- The agent runs as its own user, without root, and can't write outside its own folder.
- A rule for polkit lets that user sleep, restart and power off the PC, and nothing else. It can't override something that asked the PC to stay on, such as a system update.
- The agent can't talk to Docker, because that would be as good as root. A separate helper does. Only
  the agent can reach it, it can't reach the network, and it does nothing but start, stop, restart or update the
  containers you allow.
- The helper also keeps the login of What's Up Docker, in a file that only root can read.
- The Remote gets to see only those containers, and never their settings, which may hold passwords.
- Apps are opened by another small helper, which runs as you while you are logged in. It opens only the apps you allow, with
  nothing added to them, and never while the screen is locked (on GNOME, KDE and Cinnamon).
- Keys and typing each have a switch of their own. They only work in the apps you allow, while one of those is in front, and
  never in a terminal. What was typed isn't logged. Whoever can type in an app can do most of what you can do in it, so
  leave it off for programming tools with a terminal inside, and don't type passwords this way.
- The mouse has a switch too. It moves everywhere, but only clicks and scrolls on a window of an app you allow. Never in a
  terminal, on a locked screen, or on what the desktop draws itself, such as the top bar or the panel. The
  only exception is the menu of a title bar on GNOME and Cinnamon. Something you drag can't be dropped on
  another app either. In a file manager, a click can open, move or delete files, just like your own.
- Beszel is only looked at, with an account of its own that can't change anything. The Remote keeps that login, as it keeps
  the token.
- What a Remote may do can only be changed on the PC itself, with sudo.
- Every press and every refused request is logged: `journalctl -u briareos-agent -u briareos-containers`.

Don't make the agent reachable from the internet.

## Install the agent

Needs [Rust](https://rustup.rs) and a C compiler (`sudo apt install build-essential`).

```bash
cargo test
cargo build --release
sudo agent/packaging/install.sh
```

The first install asks what your Remote may do, then shows the token and the fingerprint. Copy them: the token isn't
shown again. For a new one, run `sudo -u briareos /usr/local/bin/briareos-agent setup` and restart the service.

For a PC without Rust, `agent/package.sh` makes an archive. Copy it there, unpack it, and run its `install.sh` with sudo.

To change what the Remote may do, at any time:

```bash
sudo /usr/local/bin/briareos-agent configure
```

It saves the answers in `/etc/briareos/agent.toml`, and keeps the old ones in `agent.toml.bak`.

## Install the driver

Needs [uv](https://docs.astral.sh/uv/), and once `rustup target add aarch64-unknown-linux-musl`.

```bash
driver/package.sh
```

Upload the archive it makes in the Remote's web configurator: **Integrations**, **Add new**, **Install custom**. Then start
the setup, and enter the PC's address, token and fingerprint.

Put the **status** on the same page as the buttons. That's where it says "Press again to restart", and which PC.

If you allowed any containers on the PC, the setup also asks which ones you want on the Remote. To pick others later, run
the setup again.

### Updating containers

Briareos leaves this to [What's Up Docker](https://github.com/getwud/wud) (WUD), if it runs on the same PC with a `docker`
trigger. `configure` finds it, asks for its login, and asks which containers a Remote may update.

WUD can also install updates by itself. To see an update first and decide yourself, give the container this label in its
compose file, with the name of your trigger. `configure` says what it is:

```yaml
labels:
  - wud.trigger.exclude=docker.update
```

**Check for updates** only looks at containers with that label, because WUD would install the others' updates right away.

### Opening apps

Tick the apps in `configure`, run the setup of the driver again, and add **apps** to a page: a screen with a button for each.
An app that is open already comes to the front, and another press goes to its next window.

More pages follow if you allow them: **Control** with arrows and windows, **Numbers** and **Letters**. Some real buttons
work too:

| Button on the Remote | On the PC |
|---|---|
| D-pad and OK | Arrow keys and Enter |
| Back | The parent folder in a file manager, the previous page in a browser, and Escape elsewhere |
| Back, held | Escape |
| Channel up and down | Next and previous window |

The Remote takes over that screen when you add it, and then it's yours to change. An app you pick later comes along as a
command, for a button you make yourself. To get a new screen, also after allowing keys or
typing, remove it from the Remote and add it again.

| Desktop | Opens apps | To the front, windows, keys, typing and mouse |
|---|---|---|
| GNOME 46 and newer | Yes | Yes, with the extension that comes with the agent |
| KDE Plasma 6 | Yes | Yes. Typing needs a recent version: KWin's input interface has to be version 6 |
| Cinnamon 6.0 and newer | Yes | Yes, with the extension that comes with the agent |
| Others | Launches them, like a click on their icon | Not yet |

On GNOME, log out and back in once after the install, and turn the extension on:

```bash
gnome-extensions enable briareos@fattykidd.github.io
```

On Cinnamon, turn it on in **System Settings > Extensions > Briareos**. No need to log out.

In many apps, such as a browser, **Next section** (F6) jumps from the address bar to the page and back.

### Trackpad

Turn on the mouse in `configure`, run the setup of the driver again, and add **trackpad** to a page. Needs GNOME,
KDE or Cinnamon, and a Remote with firmware 2.14 or newer.

| On the trackpad | On the PC |
|---|---|
| Slide | Moves the mouse. The faster, the farther |
| Tap, or tap twice | Click, or double click |
| Tap, then slide at once | Drags |
| Hold | Right-click |
| The strip on the right | Scrolls |

With keys allowed, the D-pad, OK, Back and Channel work as they do on the apps screen. **Home** closes the trackpad. Without
keys, Back closes it.

The PC serves the page itself, so it goes over the same encrypted connection as everything else. If a button is still held
when the connection is lost, the PC lets go of it after 5 seconds.

### Readings from Beszel

[Beszel](https://github.com/henrygd/beszel) knows how a PC is doing. If you have it, the setup of the driver asks for its
address and login, and which of these you want on the Remote:

| Tile | Says |
|---|---|
| Processor, Memory | `12 %` |
| Temperature | `54 °C` |
| Graphics card | `8 %, 47 °C` |
| Network | `2.4 MB/s`, up and down together |
| System drive | `38 % full` |
| Fullest drive | `Movies4 is 94 % full` |
| System updates | `12 ready, 3 for security` |
| Services | `None failed` |
| All containers | `38 running`, or how many have a problem |

Make an account for it in Beszel, with the role **readonly** and **Verified** turned on, and share your PCs with it. The
driver asks the hub itself, so nothing has to be installed on the PCs. While a PC is off, the drives and updates keep
their last figure, and the rest says so.

With an `http` address the password goes over your network unencrypted, like when you log in to Beszel yourself. An
`https` address needs a certificate from a known authority.

To wake a PC, Wake-on-LAN has to be on in its network settings (`ethtool` shows `Wake-on: g`) and in its BIOS. On ASUS
boards that's **Advanced > APM Configuration > Power On By PCI-E**.

## Credits

The readings come from [Beszel](https://github.com/henrygd/beszel) by Henry Dollman (henrygd).
Container updates are the work of [What's Up Docker](https://github.com/getwud/wud).
The trackpad follows two others: [PC Trackpad](https://github.com/andysub/Unfolded-track-pad) by andysub, who was first, and the
one over the network in uc-intg-htpc by Meir Miyara.
The idea for Briareos comes from [uc-intg-htpc](https://github.com/mase1981/uc-intg-htpc) by Meir Miyara (mase1981).
The driver is built with Unfolded Circle's [Rust SDK](https://github.com/unfoldedcircle/integration-rust-sdk).

KDE's input interface is described in `agent/src/kde/fake-input.xml`, by Martin Gräßlin and the KDE project
(LGPL-2.1-or-later).

## License

[MPL-2.0](LICENSE)
