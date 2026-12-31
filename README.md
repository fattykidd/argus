# Argus

Check on and control Linux PCs from an Unfolded Circle Remote.

- **Agent** (`agent/`): runs on each PC and answers the Remote.
- **Driver**: runs on the Remote. Not written yet.

The agent can only do one thing so far: say that the PC is on, and for how long.

## Security

- Every connection is encrypted. The Remote checks the certificate's fingerprint, so another PC can't pose as this one.
- Every request needs the secret token. The agent keeps only a hash of it.
- Only the addresses in `/etc/argus/agent.toml` get an answer.
- The agent runs as its own user, without root, and can't write outside its own folder.
- Refused requests are logged: `journalctl -u argus-agent`.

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
