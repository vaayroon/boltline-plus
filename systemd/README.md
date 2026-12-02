# systemd user service (Linux)

Runs `boltline daemon` in the background for your user, so that pressing
Easy-Switch on one device moves the other devices on the same receiver too.

Requires the udev rule (`udev/README.md`). Install it on every host that
should follow: the daemon only acts on the receiver of the host it runs on.

Install:

```sh
cargo install --locked --path crates/boltline-cli
install -Dm 0644 systemd/boltline-daemon.service ~/.config/systemd/user/boltline-daemon.service
systemctl --user daemon-reload
systemctl --user enable --now boltline-daemon.service
```

Check:

```sh
systemctl --user status boltline-daemon.service
journalctl --user -u boltline-daemon.service -f
```

The unit expects the binary at `~/.cargo/bin/boltline`; edit `ExecStart` if
it lives elsewhere. The service restarts after 10 s if the receiver is
unplugged or not found.

Uninstall:

```sh
systemctl --user disable --now boltline-daemon.service
rm ~/.config/systemd/user/boltline-daemon.service
systemctl --user daemon-reload
```
