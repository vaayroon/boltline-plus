# udev rule (Linux)

`boltline` talks to `/dev/hidraw*` nodes, which are root-only by default.
`70-boltline.rules` grants the user at the local seat access to Logitech
HID++ interfaces through systemd-logind ACLs (`uaccess`).

Install:

```sh
sudo install -m 0644 udev/70-boltline.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=hidraw
```

Check (your user should appear with `rw`):

```sh
getfacl /dev/hidraw*
```

Uninstall: remove `/etc/udev/rules.d/70-boltline.rules` and reload the rules.
