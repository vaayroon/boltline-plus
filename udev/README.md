# udev rule (Linux)

`boltline` talks to `/dev/hidraw*` nodes, which are root-only by default.
`70-boltline.rules` grants access as follows:

| Device | Access |
|---|---|
| Bolt receiver, USB interface 2 (HID++) | group `plugdev` (`0660`) and the user at the local seat (`uaccess`) |
| Bolt receiver, other interfaces (keyboard and mouse input) | root only |
| Other Logitech USB devices | the user at the local seat (`uaccess`) |
| Logitech devices over Bluetooth | the user at the local seat (`uaccess`) |

Why `plugdev`: `uaccess` only applies while you have an active login session
on the machine. With lingering enabled (`loginctl enable-linger`), the
daemon starts at boot, before you log in, and needs group access to reach
the receiver. Check that you are in the group with `id`; if not,
`sudo usermod -aG plugdev $USER` and log in again.

Only the HID++ interface is opened up: the receiver's keyboard and mouse
interfaces stay root-only, so no user process can read keystrokes through
them.

Trust: HID++ access controls the receiver's pairing. Any member of
`plugdev`, even without a local session (for example over SSH), could
unpair your devices or open pairing so that a nearby device can be paired.
Keep `plugdev` limited to people you trust with your keyboard and mouse. If
you do not need the daemon before login, remove `GROUP="plugdev",
MODE="0660"` from the rule to keep the stricter `uaccess`-only access.

Install:

```sh
sudo install -m 0644 udev/70-boltline.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=hidraw
```

Then unplug and replug the receiver, so that access granted by an older
version of the rule is removed.

Check: the HID++ node of the receiver should show group `plugdev`, the
others `root`:

```sh
ls -l /dev/hidraw*
ls -l /dev/input/by-id/*Logitech*hidraw*
```

Uninstall: remove `/etc/udev/rules.d/70-boltline.rules` and reload the rules.
