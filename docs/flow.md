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
5. Later: clipboard sharing over the same link.

No input events travel over the network: the devices themselves move.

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

## Pairing

Done once, by hand, on both computers:

1. Computer A: `boltline flow pair` listens and prints its addresses.
2. Computer B: `boltline flow pair <address of A>` connects.
3. Both run the Noise XX handshake without a pinned key and show a 6-digit
   code derived from the handshake hash. The user checks that both screens
   show the same code and confirms on each computer. A man in the middle
   would produce different codes.
4. Each computer stores the peer's public key and address.

## Files

Under `$XDG_CONFIG_HOME/boltline/` (default `~/.config/boltline/`):

- `flow-key`: this computer's private key, mode 0600.
- `flow.toml`: listen port, peer address, peer public key, and the side of
  the screen the peer is on (`left`, `right`, `top`, `bottom`).

## Messages

JSON inside the encrypted frames, so the set can grow:

- `Hello { version, listen_port }`: first message after the handshake.
- `Ping`, `Pong`: liveness.
- `Enter { edge, position }` and its answer: added with edge switching.
- Clipboard messages: added last.

## Not covered yet

Automatic discovery (a possible approach: compare the receiver identities
each device stores per Easy-Switch channel, see `docs/protocolo.md`),
Windows and other desktops, more than two computers.
