# BoltLine+

Native tool for Logitech HID++ devices (Bolt receivers and Bluetooth) on
Linux, written in Rust. Windows support is planned.

- `boltline list`: receivers, devices, battery and current Easy-Switch channel.
- `boltline features <device>`: HID++ 2.0 features of a device.
- `boltline switch <channel>`: move keyboard and mouse to another channel
  (refused if the channel has no paired host, or if it is paired with the
  receiver they are using now).
- `boltline daemon`: when one device changes channel with its Easy-Switch
  key, the others follow. With a paired computer (`boltline flow pair`) and
  a side (`boltline flow side`), it also does Flow: when the pointer reaches
  the outer screen edge facing the other computer, and that computer's
  daemon answers, the keyboard and mouse switch to it and its pointer comes
  in at the same height (Qtile only for now). The copied text or PNG image
  goes with the pointer (or with the keyboard's Easy-Switch key) and is
  ready to paste there (needs `wl-clipboard` on Wayland or `xclip` on X11). `--dry-run` prints instead.
- `boltline pair`: pair a device in pairing mode with the Bolt receiver
  (select the Easy-Switch channel and hold its key until the light blinks
  fast; asks before pairing and shows the passkey to type or click).
- `boltline unpair <device>`: remove a device from its Bolt receiver (asks
  first).
- `boltline desktop`: desktop backend, screens, pointer position and what the clipboard offers (needs `wl-clipboard` on Wayland or `xclip` on X11)
  (read-only; groundwork for Flow; supported: Qtile on X11 and Wayland).
- `boltline flow pair [address] [--side left|right|top|bottom]`: pair with
  the other computer once, comparing a 6-digit code on both screens;
  `boltline flow serve` and `boltline flow ping` check the encrypted link
  (TCP port 58710). `boltline flow side left|right|top|bottom` changes the
  side where the other computer is, without pairing again. `boltline flow
  clipboard [on|off]` shows or sets clipboard sharing (on by default; off,
  this computer neither sends nor accepts clipboard content). See
  `docs/flow.md`.

## Install (Debian, Ubuntu)

Download the `.deb` from the
[releases](https://github.com/vaayroon/boltline-plus/releases) page, then:

```sh
sudo apt install ./boltline_*_amd64.deb
systemctl --user enable --now boltline-daemon.service   # optional: Easy-Switch sync
```

After an upgrade, run
`systemctl --user daemon-reload && systemctl --user restart boltline-daemon.service`
if you enabled it (the reload avoids a harmless "unit file changed on disk"
warning). The package installs a udev rule so `boltline` works without root:
members of the `plugdev` group can use the Bolt receiver even before logging in, so the
daemon works from boot. Unplug and replug the receiver after installing or upgrading, and if
`boltline list` finds no devices.

## Build from source

Needs Rust stable and `libudev-dev` and `pkg-config`:

```sh
cargo build --release
```

See `udev/README.md` and `systemd/README.md` for manual installation.
Protocol notes: `docs/protocolo.md`.

## Known limitations

- `boltline daemon` follows the keyboard's Easy-Switch keys. The MX Master 3S
  Easy-Switch button sends no notification, so pressing it moves only the
  mouse. Use the keyboard keys to move both. Details in `docs/protocolo.md`.
- Pairing a device the receiver already knows adds a second entry instead
  of replacing the first; `boltline unpair` removes the one you no longer
  use.
- After `boltline unpair`, the device still believes the channel it was
  paired on has a host. `boltline switch` and `boltline daemon` refuse a
  channel paired with the receiver the device is using now, which covers
  this case on the same computer; they cannot tell whether another
  computer's receiver is still there or switched on.

## License

Apache-2.0, see `LICENSE` and `NOTICE`.
