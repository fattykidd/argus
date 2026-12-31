# Argus

Check on and control Linux PCs from an Unfolded Circle Remote.

- **Agent** (`agent/`): runs on each PC and answers the Remote.
- **Driver**: runs on the Remote. Not written yet.

What the agent can do so far:

| Request | What it does |
|---|---|
| `GET /v1/status` | Says the PC is on, and for how long |
| `POST /v1/power/sleep` | Puts it to sleep |
| `POST /v1/power/restart` | Restarts it, on the second press within 5 seconds |
| `POST /v1/power/power-off` | Turns it off, on the second press within 5 seconds |

The power actions are off until you list them in `/etc/argus/agent.toml`.

## Security

- Every connection is encrypted. The Remote checks the certificate's fingerprint, so another PC can't pose as this one.
- Every request needs the secret token. The agent keeps only a hash of it.
- Only the addresses in `/etc/argus/agent.toml` get an answer.
- The agent runs as its own user, without root, and can't write outside its own folder.
- A rule for polkit lets that user sleep, restart and power off the PC, and nothing else. It can't override something that asked the PC to stay on, such as a system update.
- Every power press and every refused request is logged: `journalctl -u argus-agent`.

Don't make the agent reachable from the internet.

## Install

Needs [Rust](https://rustup.rs) and a C compiler (`sudo apt install build-essential`).

```bash
cargo test
cargo build --release
sudo agent/packaging/install.sh
```

The first install shows the token and the fingerprint. Copy them: the token isn't shown again.
For a new one, run `sudo -u argus argus-agent setup` and restart the service.

## Credits

The idea comes from [uc-intg-htpc](https://github.com/mase1981/uc-intg-htpc) by Meir Miyara (mase1981).

## License

[MPL-2.0](LICENSE)
