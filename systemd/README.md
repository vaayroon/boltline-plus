# systemd user service (Linux)

Runs `boltline daemon` in the background for your user, so that pressing
Easy-Switch on one device moves the other devices on the same receiver too.
Install it on every host that should follow: the daemon only acts on the
receiver of the host it runs on.

## With the `.deb` package

The package installs the unit in `/usr/lib/systemd/user/` but does not
enable it. Enable it for your user:

```sh
systemctl --user enable --now boltline-daemon.service
```

## From source

Requires the udev rule (`udev/README.md`).

```sh
cargo build --release
sudo install -m 0755 target/release/boltline /usr/local/bin/
install -Dm 0644 systemd/boltline-daemon.service ~/.config/systemd/user/boltline-daemon.service
systemctl --user daemon-reload
systemctl --user enable --now boltline-daemon.service
```

The unit runs `boltline` by name; systemd looks for it in `/usr/local/bin`
and `/usr/bin` (not in `~/.cargo/bin`).

## Check

```sh
systemctl --user status boltline-daemon.service
journalctl --user -u boltline-daemon.service -f
```

If the receiver is missing or unplugged, the daemon keeps running and
looks for it again every 5 s. If the daemon itself fails, systemd restarts
it after 10 s, with the delay growing up to 10 min (systemd 254 or later;
older versions keep a fixed 10 s).

After upgrading `boltline` (package or source), restart the service so it
runs the new binary:

```sh
systemctl --user restart boltline-daemon.service
```

## Disable

```sh
systemctl --user disable --now boltline-daemon.service
```

For a source install, also remove
`~/.config/systemd/user/boltline-daemon.service` and run
`systemctl --user daemon-reload`.
