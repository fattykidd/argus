# Argus

Check on and control Linux PCs from an Unfolded Circle Remote.

- **Agent** (`agent/`): runs on each PC and answers the Remote.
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

Everything except the status is off until you allow it, with `sudo argus-agent configure` on the PC.

## Security

- Every connection is encrypted. The Remote checks the certificate's fingerprint, so another PC can't pose as this one.
- Every request needs the secret token. The agent keeps only a hash of it.
- Only the addresses you allow get an answer.
- The agent runs as its own user, without root, and can't write outside its own folder.
- A rule for polkit lets that user sleep, restart and power off the PC, and nothing else. It can't override something that asked the PC to stay on, such as a system update.
- The agent can't talk to Docker, because that would be as good as root. A separate helper does. It has no network, only
  the agent can reach it, and it does nothing but start, stop or restart the containers you allow.
- The Remote gets to see only those containers, and never their settings, which may hold passwords.
- What a Remote may do can only be changed on the PC itself, with sudo.
- Every press and every refused request is logged: `journalctl -u argus-agent -u argus-containers`.

Don't make the agent reachable from the internet.

## Install the agent

Needs [Rust](https://rustup.rs) and a C compiler (`sudo apt install build-essential`).

```bash
cargo test
cargo build --release
sudo agent/packaging/install.sh
```

The first install asks what your Remote may do, then shows the token and the fingerprint. Copy them: the token isn't
shown again. For a new one, run `sudo -u argus argus-agent setup` and restart the service.

For a PC without Rust, `agent/package.sh` makes an archive. Copy it there, unpack it, and run its `install.sh` with sudo.

To change what the Remote may do, at any time:

```bash
sudo argus-agent configure
```

It saves the answers in `/etc/argus/agent.toml`, and keeps the old ones in `agent.toml.bak`.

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

To wake a PC, Wake-on-LAN has to be on in its network settings (`ethtool` shows `Wake-on: g`) and in its BIOS. On ASUS
boards that's **Advanced > APM Configuration > Power On By PCI-E**.

## Credits

The idea comes from [uc-intg-htpc](https://github.com/mase1981/uc-intg-htpc) by Meir Miyara (mase1981).
The driver is built with Unfolded Circle's [Rust SDK](https://github.com/unfoldedcircle/integration-rust-sdk).

## License

[MPL-2.0](LICENSE)
