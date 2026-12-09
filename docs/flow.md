# Flow design

BoltLine+ Flow moves keyboard and mouse to the other computer when the
pointer reaches the screen edge that faces it, like Logitech Flow, without
Logitech software or cloud services. This document is the design agreed
before implementation (see `odd/tasks/flow.md`).

## How a switch works

1. Each computer runs `boltline daemon`. Keyboard and mouse are paired with
   both computers, one Easy-Switch channel each (already required for
   Easy-Switch sync).
2. The daemon reads the pointer position through the desktop backend
   (`crates/desktop`, Qtile on X11 and Wayland).
3. When the pointer reaches the edge facing the peer, the daemon checks that
   the peer answers on the network, tells it where the pointer leaves, and
   switches keyboard and mouse with Change Host, through the same safety
   plan as `boltline switch`.
4. The peer places the pointer at the matching point of its opposite edge.
5. The clipboard follows over the same link (see Clipboard).

### Edges

- The frontier is the **outer edge of the whole screen layout** on the side
  set with `boltline flow side` (or `--side` when pairing): with three
  screens side by side and the peer on the left, only the left edge of the
  leftmost screen counts; borders between screens never do.
- The crossing point is sent as a position along that edge in
  ten-thousandths of the layout's height (or width for top and bottom), so
  layouts of different sizes map onto each other. The peer places the
  pointer 40 pixels inside its facing edge, on the nearest screen that
  touches that edge.
- One crossing gives one switch: the edge is armed again only after the
  pointer moved 80 pixels away from it. After handing over, the daemon
  moves its own pointer 40 pixels inside so it does not rest on the edge.
- The pointer is read every 15 ms; the screen layout every 2 s.

### Which channel leads to the peer

Each device may use a different Easy-Switch channel for the peer. While a
device is connected to a computer, that computer's daemon knows the channel
the device uses to reach it; the daemons tell each other these routes
(device name and channel) and the identities of their own receivers (the 6
bytes each device stores per channel in Hosts Info, see
`docs/protocolo.md`). Each daemon keeps the last route of every device,
when it looks up its own devices and when the peer reports: a device asleep,
off or on the other computer reports nothing and keeps the route it had.
Both lists (its own and the peer's) are saved in `flow-state.json`, so a
restart or a reboot of either computer does not forget them; what the peer
reports after a restart replaces what was remembered for those devices. Device
names are compared ignoring case (receivers and devices spell them
differently). For each device, the target is the channel the peer
reported for it. A receiver identity alone is not enough: after an unpair,
a stale channel still names the same receiver as the real one. Without a
route for the device, the target is the paired channel whose receiver the
peer reported; if several are (a stale one after an unpair), the channel
every reported device uses wins when it is one of them. If the peer reported
none yet (its devices have never been connected while its daemon ran), the
target is the only paired channel whose receiver differs from the current
one. With no match or several matches, nothing is switched. The result
then goes through the same checks as `boltline switch` (paired, not the
current receiver), all devices or none.

### Order of a hand-over

1. Pointer at the armed edge; the peer is connected (a message within 3 s).
2. Read the channels of the devices again and plan the moves for all of
   them; any refusal stops here. Looking for devices takes seconds, so the
   daemon does it every 10 s in the background and, at the edge, only reads
   the channels of the devices connected now (about 0.4 s for two Bolt
   devices). Flow knows every device paired with this computer's receivers,
   connected or not, and takes their state from the Easy-Switch watcher
   (the `connected` / `disconnected` lines), so a device that arrived a
   moment ago is moved with the others and a device away is skipped
   without waiting for it to time out. A lookup older than the watcher's
   last report does not undo it. If a connected device does not answer, it
   falls back to a full lookup. Lookups add devices to the list and refresh
   the names of those they read; a device away keeps the name read from it
   (the receiver's is shortened, `MX Master 3S M`, and would not match the
   peer's route). A device is its receiver and slot, so a name read wrong
   once does not leave a second entry; the devices of a receiver a lookup no
   longer finds (unplugged, or back under another path) are dropped.
3. Send `Enter { id, position }`; the peer places its pointer and answers
   `Entered { id }`. Without that answer within 1 s, nothing is switched.
   A daemon in `--dry-run` only prints where the pointer would go and does
   not answer, so the other computer never switches towards it.
4. Change Host on each device. A connected device whose details cannot be
   read at that moment stops the hand-over before step 3. If a device fails
   during step 4, the ones already switched stay on the peer (they no longer
   answer here); the daemon says so, and their Easy-Switch key brings them
   back.

### Known limits

- A host on the network without the key can keep the 8 handshake slots
  busy and prevent the link from coming back; Flow then refuses to switch
  (it never switches towards an absent peer).
- `boltline daemon` also runs Easy-Switch sync. After a Flow switch, if a
  device reports the host change, the sync could move the other devices to
  that device's channel number; with the same channel for the peer on all
  devices (the usual setup) this is the same move.

- The daemon starts Flow from the remembered routes (`flow-state.json`) and
  looks its devices up in the background: that lookup waits for every
  device that is off or away to time out (17 s seen with the mouse off and
  the keyboard on the other computer). A crossing before it finishes waits
  for it (up to 15 s) and switches when it is done, instead of starting a
  second lookup behind it. A crossing that takes 1 s or more to read the
  devices says so in the log (`Flow: devices read in ...`).
- A hand-over that falls back to a full device lookup waits if the
  background lookup is running (one lookup at a time per process, see
  `docs/protocolo.md`): up to a few seconds more, rarely.

No input events travel over the network: the devices themselves move.

## Clipboard

After a hand-over, the computer that gave the devices away reads its
clipboard and sends it (`Clip` messages); the other computer writes it to
its own clipboard, so it is ready to paste once the devices arrive.

- Content: text (UTF-8, at most 1 MiB) or a PNG image (at most 16 MiB). An
  image wins when both are offered. Other types (files, HTML only) are not
  sent.
- Tools: `wl-paste` / `wl-copy` (package `wl-clipboard`) when
  `WAYLAND_DISPLAY` is set, else `xclip` when `DISPLAY` is set. Each tool
  run is limited to 3 s.
- A daemon without those variables (the systemd user service starts at
  boot, before login) reads `WAYLAND_DISPLAY`, `DISPLAY` and `XAUTHORITY`
  from the user's systemd manager (`systemctl --user show-environment`) at
  each use, so the clipboard and the Qtile socket work once the session
  has told it. Desktops that do not tell systemd need, at login:
  `systemctl --user import-environment WAYLAND_DISPLAY DISPLAY XAUTHORITY`
  (or `dbus-update-activation-environment --systemd ...`).
- Content both computers already have (the last one sent or received) is
  not sent again.
- The keyboard's Easy-Switch key also sends it, when the new channel leads
  to the paired computer: the channel the peer reported for that device
  (names compared ignoring case), or, if the peer did not report that
  device, the channel all its reported devices use. The keyboard announces
  the switch as it leaves; the mouse's channel button announces nothing, so
  it sends nothing. A switch older than 2 s when Flow sees it (Flow not
  running yet) is dropped.
- One content is sent at a time; the clipboard never delays the hand-over
  (it runs in its own thread, after the switch).
- `--dry-run` sends nothing (it never hands over) and prints what it would
  write instead of writing.
- `boltline flow clipboard off` (or `clipboard = false` in `flow.toml`)
  turns sharing off on that computer: it neither reads its clipboard to send
  it nor writes what the other computer sends (the daemon says it ignored
  it). The daemon reads the setting at each use, so no restart is needed;
  if the file cannot be read, nothing is shared. `boltline flow clipboard`
  shows the setting.
- Two contents arriving within moments of each other may be written in
  either order (each write runs in its own thread).
- The primary selection (middle-click paste) is not shared: it changes with
  every text selection, so anything highlighted would travel.
- `boltline desktop` shows the clipboard backend, the offered types and what
  would be sent (size only, never the content). Logs give type and size only.

## Link between daemons

- **Transport**: one TCP connection on the local network. Default port
  58710, configurable.
- **Security**: Noise protocol `Noise_XX_25519_ChaChaPoly_BLAKE2s` (the
  `snow` crate). Each computer has a static X25519 key pair. After pairing,
  a daemon accepts a connection only if the remote static key is the pinned
  peer key; every message after the handshake is encrypted and
  authenticated.
- **Framing**: each Noise message is sent as a 2-byte big-endian length
  followed by the message (Noise limits messages to 65535 bytes).
- **Who connects**: both daemons listen; the one whose public key sorts
  first also dials, so there is one connection.
- **Liveness**: a ping every second; the peer counts as present while any
  message arrived in the last 3 seconds. No switch towards an absent peer.
- **Handshakes**: each incoming connection is authenticated on its own
  thread with an overall deadline of 5 s (at most 8 at a time), so a slow or
  unknown client cannot block the peer. On Windows the deadline closes the
  socket but does not wake a read already waiting, so a client sending a
  byte now and then can hold a slot up to 10 s (deadline plus the 5 s read
  timeout).
- Any newly authenticated connection replaces the current one; a
  `boltline flow ping` against a running daemon therefore drops the link for
  about a second, until the dialing side connects again.

## Pairing

Done once, by hand, on both computers:

1. Computer A: `boltline flow pair` listens and prints its addresses.
2. Computer B: `boltline flow pair <address of A>` connects.
3. Both run the Noise XX handshake without a pinned key. Inside the
   encrypted link, a commit-reveal exchange fixes the code:
   - B (the connecting side) picks a random 32-byte value `nB` and sends
     `pair_commit` with `BLAKE2s("boltline-flow commit" ‖ h ‖ nB)`, where `h`
     is the handshake hash.
   - A answers `pair_nonce` with its own random value `nA`.
   - B sends `pair_reveal` with `nB`; A checks it against the commitment
     and drops the connection if it does not match.
   - Both show the 6-digit code from the first 4 bytes of
     `BLAKE2s("boltline-flow code" ‖ h ‖ nB ‖ nA)`, modulo 1 000 000.

   The user checks that both screens show the same code and confirms on
   each computer. A code taken from the handshake hash alone is not enough:
   a man in the middle sends the last handshake message and can try many
   payloads until the two hashes give the same code. With commit-reveal,
   every side fixes its value before it sees the other side's, so a man in
   the middle gets equal codes only by chance (1 in a million per attempt).
4. Each computer stores the peer's public key and address.

## Files

Under `$XDG_CONFIG_HOME/boltline/` (default `~/.config/boltline/`):

- `flow-key`: this computer's private key, mode 0600.
- `flow.toml`: listen port, peer address, peer public key, and the side of
  the screen the peer is on (`left`, `right`, `top`, `bottom`).
  `clipboard = false` turns clipboard sharing off; the key is written only
  when off, and versions before it refuse a file that has it.
- `flow-state.json`: the receivers and routes this computer and the peer
  reported last (see "Which channel leads to the peer"), written by the
  daemon when they change (checked every 10 s). Entries are never removed:
  after replacing a receiver or renaming a device, stop the daemon and delete
  the file. A damaged file is reported and ignored.

## Messages

JSON inside the encrypted frames, so the set can grow:

- `PairCommit { digest }`, `PairNonce { nonce }`, `PairReveal { nonce }`:
  only while pairing, before `Hello` (see Pairing); hex strings.
- `Hello { version, listen_port, receivers, routes }`: first message after the
  handshake (after the pairing exchange when pairing); `receivers` lists
  this computer's receiver identities in hex and may be absent.
- `Receivers { receivers, routes }`: the lists changed. `routes` (also in
  `Hello`, may be absent) holds `{ device, channel }` for each device
  the sender has seen connected: the 1-based channel it uses to reach the
  sender. The receiver adds both lists to what it knew (see "Which channel
  leads to the peer").
- `Ping`, `Pong`: liveness.
- `Enter { id, position }`: the pointer comes to the receiving computer
  through its edge facing the sender, at `position` (0..=10000).
- `Entered { id }`: answer to the `Enter` with the same `id`, the pointer is
  placed. An answer with another id (late, after a timeout) is ignored, and
  the receiver skips an `Enter` older than 1 s.
- `Clip { id, mime, total, offset, data }`: part of the sender's clipboard.
  `mime` is `text/plain;charset=utf-8` (at most 1 MiB) or `image/png` (at
  most 16 MiB); `data` is base64 of at most 45000 bytes starting at
  `offset`, so a part fits in one frame. Parts of one content share `id` and
  come in order; the content is complete when `total` bytes arrived. A part
  that does not continue the content (gap, other id, past `total`, other
  type) drops it; a part with `offset` 0 starts a new one. Parts belong to
  one connection.

## Not covered yet

Automatic discovery (a possible approach: compare the receiver identities
each device stores per Easy-Switch channel, see `docs/protocolo.md`),
Windows and other desktops, more than two computers.
