# HID++ protocol notes

Clean-room notes on the Logitech HID++ protocol as observed on our own
hardware. Sources: public protocol knowledge (Solaar, logiops used as
references for understanding only, no code copied) and real device replies.

## Test hardware

| Device | Connection | Notes |
|---|---|---|
| Logi Bolt receiver | USB `046d:c548` | Linux driver: `hid-generic` (no `logitech-dj` split) |
| MX Keys S | Bolt slot 1 | wpid `B378`, HID++ 4.5 |
| MX Master 3S | Bolt slot 3 | wpid `B034`, HID++ 4.5 |

On Linux the Bolt receiver exposes four HID interfaces. Only interface 2
(usage page `0xFF00`, report IDs `0x10`/`0x11`) carries HID++. With
`hid-generic` there is no per-device hidraw node: paired devices are
addressed through the receiver node by device index.

## Report framing

| byte | meaning |
|---|---|
| 0 | report ID: `0x10` short (7 B), `0x11` long (20 B), `0x12` very long (64 B) |
| 1 | device index: `0xFF` receiver or directly connected device, `1..=6` paired slot |
| 2 | HID++ 1.0 sub-ID, or HID++ 2.0 feature index |
| 3 | HID++ 1.0 register address, or HID++ 2.0 `function << 4 \| sw_id` |
| 4.. | parameters (3, 16 or 60 bytes) |

- Software ID `1..=15` lets the host match replies; `0` marks notifications.
- Devices may answer a short request with a long report.

## Error replies

- HID++ 1.0: short report, sub-ID `0x8F`; params = `[failed sub-ID, failed address, error code]`
  (header byte 3 holds the failed sub-ID).
- HID++ 2.0: long report, feature index `0xFF`; header byte 3 = failed feature
  index; params = `[failed function|sw_id, error code, ...]`.

| code | HID++ 1.0 | HID++ 2.0 |
|---|---|---|
| 0x01 | invalid sub-ID | unknown |
| 0x02 | invalid address | invalid argument |
| 0x03 | invalid value | out of range |
| 0x04 | connect fail | hardware error |
| 0x05 | too many devices | Logitech internal |
| 0x06 | already exists | invalid feature index |
| 0x07 | busy | invalid function ID |
| 0x08 | unknown device | busy |
| 0x09 | resource error | unsupported |
| 0x0A | request unavailable | |
| 0x0B | invalid param value | |
| 0x0C | wrong PIN code | |

## Linux enumeration quirk

`hidapi` (hidraw backend) reports the receiver HID++ node once per
top-level usage of its report descriptor, so `/dev/hidraw3` appears twice.
Enumeration must deduplicate by path.

### Devices behind Unifying and Lightspeed receivers

The kernel driver `hid-logitech-dj` handles Unifying and Lightspeed
receivers (not Bolt: the Bolt receiver `046d:c548` uses `hid-generic`). For
each paired device it creates a virtual HID device with its own hidraw node.
Seen on PC1 with a G502 Lightspeed and its receiver `046d:c539`:

| hidraw | `HID_ID` | `HID_PHYS` | driver |
|---|---|---|---|
| receiver, interface 2 | `0003:046D:C539` | `usb-0000:05:00.4-1/input2` | `logitech-djreceiver` |
| G502 | `0003:046D:407F` | `usb-0000:05:00.4-1/input2:1` | `logitech-hidpp-device` |

- The device node reports bus USB, vendor `046d` and product = the device's
  wireless ID (`407f`); hidapi gives it the receiver's USB name ("USB
  Receiver"), so it looks like a device plugged in by cable.
- In sysfs its parent is the receiver's HID device
  (`.../3-1:1.2/0003:046D:C539.000B/0003:046D:407F.000C`), and `HID_PHYS`
  ends with `:<slot>`.
- HID++ pings at index `0xFF` on that node got no answer we recognise, even
  with the mouse on: two pings with a retry each, 8 s per lookup.

Enumeration skips hidraw nodes whose HID device hangs from another HID
device; those devices are reached through their receiver. Other software
(Solaar, logiops) does the same. Windows has no such driver. Lightspeed
receivers themselves are not supported yet (they answer the Bolt pairing
register `0xB5`/`0x51` with error `0x03`; Unifying and Lightspeed use the
`0x2n` pages instead).

## Receiver registers (HID++ 1.0)

Requests go to device index `0xFF`. Sub-ID `0x81` reads a short register,
`0x83` reads a long register. The request is a short report; extra request
parameters go in the 3 parameter bytes. Replies echo sub-ID and address.

### `0x02` connection state (short)

Reply params `[0x00, count, 0x00]`. Observed `00 02 00` both with keyboard
and mouse connected **and** with both switched away to another host, so the
count does not reflect live connections (it likely counts paired devices).
`boltline` derives the online count from pings instead.

**Announce devices**: writing `0x02` to this register (`10 FF 80 02 02 00
00`) makes the receiver send one connection notification `0x41` per paired
device, then the write reply. Observed on PC1's Bolt receiver within 12 ms:

| report | meaning |
|---|---|
| `10 01 41 10 01 78 b3` | slot 1 (MX Keys S), link up |
| `10 03 41 10 02 34 b0` | slot 3 (MX Master 3S), link up |
| `10 ff 80 02 00 00 00` | write reply |

With both devices on the other computer, the notifications came with the
link-lost bit (`0x40` of the first parameter) set: the daemon running at
the same time printed `disconnected` for both. Every program reading the
receiver sees these notifications. Lookups use them to skip pinging a
device whose link is down: on PC2 a ping to a device off or away waited for
the timeout (2 s, retried once), about 8 s per lookup with both away; on
PC1 the same ping failed at once. Devices announced connected, or not
announced, are still pinged. The daemon's Easy-Switch watcher reports a
link state only when it changes, so these repeated announcements do not
print `connected` again.

### `0x00` notification flags (short)

Observed reply `00 01 00`.

### `0xF1` firmware info

Short read with no parameters fails with `InvalidAddress` on the Bolt
receiver. Not needed yet.

### `0xB5` receiver info (long), Bolt layout

Request params: `[sub_register, ...]`.

**Pairing information**: sub-register `0x50 + slot` (`slot` = 1..6).

```
params: 5N KK WL WH S0 S1 S2 S3 .. .. .. .. ..
        |  |  |     +-- serial (4 bytes, displayed as hex in order)
        |  |  +-------- wireless product ID, little endian
        |  +----------- device kind in low nibble (1 keyboard, 2 mouse)
        +-------------- echo of sub-register
```

Real replies:

| slot | params | meaning |
|---|---|---|
| 1 | `51 01 78b3 8870d316 01 01 80 14 01 000000` | keyboard, wpid `B378`, serial `8870D316` |
| 3 | `53 02 34b0 2316ab08 01 03 02 0a 01 000000` | mouse, wpid `B034`, serial `2316AB08` |

Bytes 8..12 are not decoded yet. An empty slot answers with HID++ 1.0 error
`UnknownDevice` (`0x08`).

**Several readers at once.** hidraw gives every reply to every program (and
thread) that has the receiver open. Successful `0xB5` replies echo the
sub-register, so a reply for another page is ignored. The error reply for
an empty slot (`8F 83 B5 08`) does not say which page it answers: two
lookups at once made each other miss devices (seen on PC1 with two threads:
1 of 2 devices found in about half the runs). The library runs one lookup
at a time per process; another program reading at the same moment can still
collide (for example `boltline list` while the daemon looks up).

HID++ 2.0 replies have the same problem: a reply carries only feature
index, function and software ID, and a Device Name chunk does not say which
offset it holds. With every reader using software ID `0x0A`, `boltline list`
on PC1 while the daemon looked up printed `MX Master 3S ForMX M` in about 1
of 7 runs: the request for offset `0x10` took the daemon's offset-0 reply
(`4d58204d617374657220335320466f72`, "MX Master 3S For"). Every request
now takes the next software ID of `1..=15` from one counter shared by all
channels of the process (shifted by the process ID), so two channels of the
daemon reading at the same moment never share one, and another program's
reply rarely matches. Observed once with a counter per channel: the
daemon refused a Hosts Info reply (`asked for channel slot 0, got slot 77`);
where that reply came from is not known. Hosts Info `getHostInfo` and `getHostDescriptor` replies
must also name the slot asked for, or the read fails (the switch checks
rely on them).

**Device name**: sub-register `0x60 + slot`, second request byte = chunk
number starting at 1.

- Chunk 1 reply: `[0x6N, 0x01, total_len, name bytes (13)...]`.
- Chunk n > 1 reply: `[0x6N, n, name bytes (14)...]`.

Real replies:

| request | params |
|---|---|
| `61 01` | `61 01 09 "MX KEYS S"` |
| `63 01` | `63 01 0e "MX Master 3S "` |
| `63 02` | `63 02 "M"` |

The mouse name stored in the receiver is 14 bytes: `MX Master 3S M`.

## Root feature ping (HID++ 2.0)

`getProtocolVersion` is function 1 of the root feature (always index `0x00`):
request params `[0, 0, ping_byte]`, reply params `[major, minor, ping_byte]`.

| target | reply |
|---|---|
| slot 1, slot 3 | `04 05 5a`: HID++ 4.5 |
| empty slot (2, 4, 5, 6) | HID++ 1.0 error `ResourceError` (`0x09`), sub-ID `0x00`, address `0x1A` |
| receiver (`0xFF`) | HID++ 1.0 error `InvalidSubId` (`0x01`): the receiver only speaks HID++ 1.0 |

A device that is asleep may miss the first ping (no reply within 500 ms)
and answer the next one, so pings are retried once on timeout.

## Feature discovery (HID++ 2.0)

- Root (`0x0000`, always index 0), function 0 `getFeature(feature_id_be16)`:
  reply `[index, flags, version]`; index 0 means unsupported.
- Feature Set (`0x0001`): function 0 `getCount` → `[count]` (root excluded);
  function 1 `getFeatureID(index)` → `[id_hi, id_lo, flags, version]`.
- Flags: `0x80` obsolete, `0x40` hidden, `0x20` engineering.

Feature indexes are per device and per firmware. On our hardware the same
feature can even have a different version (Change Host is v2 on the
keyboard and v1 on the mouse), which is why indexes are always resolved at
runtime.

### MX Keys S (34 features)

`0000 0001 0003 0005 1d4b 0020 0007 0011 1004 1b04 1814(v2) 1815(v2) 1982
40a3 4220 4521 4531 4540 00c3`, plus hidden/engineering ones
`1802 1803 1807 1816 1805 1830 1891 18a1 1e00 1e02 1602 1eb0 1861 1a20 18b0`.

### MX Master 3S (36 features)

`0000 0001 0003 0005 1d4b 0020 0021 0007 1004 1b04 1814(v1) 1815(v2) 2250
2201 2110 2121 2150 2251 00c3`, plus hidden/engineering ones
`1802 1803 1806 1816 1805 1830 1891 18a1 1e00 1e02 1602 1eb0 1861 9300
9001 1e22 9205`.

## Device Name (`0x0005`)

Function 0 → `[length]`; function 1 `getDeviceName(offset)` → up to 16
name bytes. The mouse reports `MX Master 3S For Mac`; the name stored in
the receiver (`MX Master 3S M`) is a truncated copy.

## Unified Battery (`0x1004`)

Function 1 `get_status` → `[state_of_charge %, level_flags, charging_status,
external_power]`. Level flags: `0x01` critical, `0x02` low, `0x04` good,
`0x08` full. Charging status: 0 discharging, 1-2 charging, 3 full, 4 error.

| device | reply | meaning |
|---|---|---|
| MX Keys S | `64 08 00 00` | 100 %, level full, discharging |
| MX Master 3S | `5f 08 00 00` | 95 %, level full, discharging |

Fallback for older devices: Battery Status (`0x1000`) function 0 →
`[level %, next_level %, status]`.

## Change Host (`0x1814`)

Function 0 `getHostInfo` → `[host_count, current_host (0-based), ...]`.
Both devices reply `03 00`: 3 channels, currently on channel 1.

## Hosts Info (`0x1815`)

Only read functions are used.

- Function 0 `getFeatureInfo` → observed `13 08 03` on both devices
  (third byte = 3 hosts; first two bytes not decoded yet).
- Function 1 `getHostInfo(host)` → `[host, status, bus, pages, name_len, name_max_len]`.
  `status` 1 = paired, 0 = empty.
- Function 2 `getHostDescriptor(host, page)` → `[host, 0xa0, 0x01, 6 bytes, ...]`
  for paired hosts; `InvalidArgument` for an empty host. The 6 bytes are
  identical on keyboard and mouse for the same channel, so they likely
  identify the host's receiver. Not decoded further.

| host | MX Keys S `getHostInfo` | MX Master 3S `getHostInfo` | descriptor page 0 |
|---|---|---|---|
| 0 (channel 1) | `00 01 05 01 09 18` | `00 01 05 01 16 18` | `00 a0 01 1b ea 03 88 54 e8` |
| 1 (channel 2) | `01 01 05 01 09 18` | `01 01 05 01 09 18` | `01 a0 01 b9 4e e2 97 0c c3` |
| 2 (channel 3) | `02 00 00 00 00 18` | `02 00 00 00 00 18` | error `InvalidArgument` |

## Change Host: switching

Function 1 `setCurrentHost(host)` with `host` 0-based. The device leaves
the current host immediately, so `boltline` does not wait for a reply.

Safety rule implemented in `hidpp::switch::plan`: a switch is refused unless
every target device reports, through Hosts Info, that the target channel is
paired. If any device cannot be verified, nothing is switched.

### Real switch tests

1. Channel 2 paired but host B powered off: `setCurrentHost(1)` sent to both
   devices without error; 3 s later both were online again on channel 1.
2. Host B powered with receiver B: same command; both devices went offline
   on receiver A (checked at 2 s, 5 s and 10 s).

Since the request bytes were identical, test 1 most likely also switched and
the firmware fell back to channel 1 when no host answered on channel 2.
This fallback is inferred, not confirmed.

## Notifications on an Easy-Switch key press

Passive capture on receiver A (nothing sent), host B powered off, Easy-Switch
key 2 pressed on the MX Keys S (slot 1, Change Host at feature index `0x0a`):

| Time | Report | Meaning |
|---|---|---|
| 46.315 | `11 01 0a 00 00 01` | Change Host event: function 0, sw_id 0, target host `01` (channel 2, 0-based) |
| 46.352 | `10 01 41 10 41 78 b3` | HID++ 1.0 connection notification: link lost (bit `0x40` of first parameter), wpid `B378` |
| 75.227 | `10 01 41 10 01 78 b3` | Connection notification: link up |
| 75.236 | `11 01 04 00 01 01 01` | `0x1d4b` Wireless Device Status event (index `0x04`) |
| 75.243 | `11 01 08 00 64 08` | Unified Battery event: 100 %, discharging |
| 75.251 | `11 01 0e 00 01` | `0x4220` Lock Key State event |

Findings:

- The Change Host event (`11 <slot> <Change Host index> 00 00 <target>`)
  arrives about 37 ms **before** the device drops, so the host it leaves can
  react. Only the second parameter (target) is understood; the first was `00`.
- Connection notification layout: `10 <slot> 41 <address> <flags> <wpid lo> <wpid hi>`.
  The address byte was `10` in both reports (meaning unknown).
- With host B off, the keyboard did **not** come back to channel 1 on its own
  (the user pressed key 1 after 29 s). After a software `setCurrentHost` with
  host B off, the devices did come back in about 3 s (see above). Cause unknown.

`hidpp::notification` parses both messages. `Channel` keeps unrelated
messages that arrive while it waits for a reply, so a notification is not
lost when it arrives during a request.

### Easy-Switch sync (`boltline daemon`), real test

Host B on. Easy-Switch 2 pressed on the keyboard with the daemon running:
the daemon saw the Change Host event, checked the mouse (channel 2 paired)
and sent it `setCurrentHost(1)`. Both devices disconnected from receiver A
and worked on host B. The mouse did **not** emit a Change Host event after
the software switch, so there is no echo between devices. Pressing
Easy-Switch 1 on both devices brought them back.

## MX Master 3S Easy-Switch button

Passive capture on receiver A (2026-12-03) while the user pressed the
mouse's single Easy-Switch button, which cycles channels 1 -> 2 -> 3 -> 1:

- Leaving: **no** Change Host event and no connection notification from the
  mouse (slot 3). The keyboard (Change Host v2) sends the event; the mouse
  (Change Host v1, also at index `0x0a`) does not.
- Coming back: only `11 03 04 00 01 01 01` (`0x1d4b` Wireless Device Status)
  and `11 03 08 00 5f 08` (Unified Battery, 95 %).

Reprogrammable Controls v4 (`0x1b04`, index 9) lists 8 controls; flags as
read with `getCidInfo`:

| CID | Flags | Divertable |
|---|---|---|
| `0x0050`, `0x0051` | `0x01` | no |
| `0x0052`, `0x0053`, `0x0056`, `0x00c3`, `0x00c4` | `0x31` | yes |
| `0x00d7` | `0xa0` (virtual) | yes |

The Easy-Switch button does not appear as a physical control, so it cannot
be diverted to software. Consequence: `boltline daemon` follows the
keyboard's Easy-Switch keys, but cannot react to the mouse button on the
host the mouse leaves.

Possible solution, not implemented: the daemon on the destination host
sees the mouse arrive (`0x1d4b` event) and tells the daemon on the origin
host over the network to move the keyboard. Needs host discovery and
authenticated messages.

## Bolt pairing (from public sources; discovery, pairing and unpairing verified on hardware)

Protocol facts collected from the behaviour of Solaar (commit `e7304c4`) and
logiops (commit `d3a6685`), both GPL, read for protocol facts only. Nothing
here is verified on our devices unless a "real capture" section says so.
Byte numbers count the whole frame from 0 (byte 0 = report ID, byte 2 =
sub-ID, byte 3 = address/status, payload from byte 4).

### Requirements

- Receiver notification flags (register `0x00`, 3 bytes) must include
  wireless notifications (`0x000100`). Our receiver already reports
  `00 01 00`.
- The device must be in pairing mode: hold its Easy-Switch key until the
  LED blinks fast. Pairing is believed (inferred) to replace whatever host
  is stored on the device's **currently selected** channel.

### Discovery

| Step | Message |
|---|---|
| Start | short write register `0xC0`: `10 FF 80 C0 <timeout s> 01 00` |
| Cancel | short write register `0xC0`: `10 FF 80 C0 <timeout or 0> 02 00` |
| Status | notification `0x53`: byte 3 `00` = running, other = ended; error `01` timeout / `02` failed in byte 4 or 5 (sources disagree) |
| Device info | notification `0x4F` (long), byte 5 = `00`: bytes 3-4 sequence, byte 7 kind, bytes 8-9 wpid (LE), bytes 10-15 radio address, byte 18 authentication (bit `0x01` = passkey typed on a keyboard, clear = mouse clicks) |
| Device name | notification `0x4F`, byte 5 = chunk number ≥ 1. Chunk 1: byte 6 total length, bytes 7-19 = 13 name bytes. Later chunks: no length byte, name bytes from byte 6 (verified, same layout as the `0xB5`/`0x6N` name read). Only chunks with the same sequence as the info part belong to it |

### Discovery, real capture (MX Master 3S, receiver A)

Mouse on its free channel 3, held in pairing mode; `boltline pair
--timeout 60` answered "no", so nothing was paired.

```
-> 10 FF 80 C0 3C 01 00                               start, 60 s
<- 10 FF 53 00 00 00 00                               discovery running
<- 10 FF 80 C0 00 00 00                               write ack
<- 10 03 41 10 42 34 B0                               slot 3 (the mouse) link lost: it left channel 1
<- 11 FF 4F 00 00 00 10 02 34 B0 95 8D 20 02 F9 D7 01 03 02 DA   info
<- 11 FF 4F 00 00 01 0E 4D 58 20 4D 61 73 74 65 72 20 33 53 20   name chunk 1: len 14, "MX Master 3S "
<- 11 FF 4F 00 00 02 4D 00 00 00 00 00 00 00 00 00 00 00 00 00   name chunk 2: "M"
-> 10 FF 80 C0 00 02 00                               cancel
<- 10 FF 53 01 00 00 00                               discovery ended, no error
<- 10 FF 80 C0 00 00 00                               write ack
```

- The device showed up about 7 s after the start; the info and name came
  together.
- Info part: sequence `00 00`, kind `02` (mouse), wpid `B034`, address
  `95 8D 20 02 F9 D7`, authentication byte `02` (bit `0x01` clear: mouse
  clicks). Bytes 6 (`10`), 16-17 (`01 03`) and 19 (`DA`) are unknown.
- The name is the 14-byte form the receiver also stores for the paired
  mouse ("MX Master 3S M"), not the full device name ("MX Master 3S For
  Mac").
- Status `0x53` byte 3 is `00` while running and `01` once stopped by the
  cancel, with bytes 4-5 `00` (no error).
- In a second run, the receiver kept announcing the device while waiting
  (22 times in about 40 s), each time with the next sequence number
  (`00`, `01`, ...) and its info and name again. Byte 19 of the info part
  changes between announcements (`D8`..`DE`), probably signal strength.

### Pairing

| Step | Message |
|---|---|
| Pair | long write register `0xC1`: byte 4 `01`, byte 5 slot (`00`, believed to mean "receiver picks"), bytes 6-11 radio address from `0x4F`, byte 12 authentication byte from `0x4F`, byte 13 passkey entropy (20 for keyboards, 10 for mice; one source has them swapped) |
| Cancel | long write register `0xC1` with byte 4 `02` |
| Passkey | notification `0x4D`: bytes 4-9 = six ASCII digits |
| Key press progress | notification `0x4E`: byte 3 `00` started, `01` one key or click, `04` finished (verified, see below) |
| Status | notification `0x54`: byte 3 `00` = in progress, `02` = paired (byte 11 = new slot), other = ended; error byte as in `0x53` |
| Then | connection notification `0x41` for the new slot |

### Mouse pairing, real capture (MX Master 3S, receiver A)

Mouse on channel 3 in pairing mode; the receiver already had it in slot 3
(paired on channel 1). `boltline pair`, answered "yes", passkey entered
with mouse clicks. Discovery was still running when the pair write went
out.

```
-> 11 FF 82 C1 01 00 95 8D 20 02 F9 D7 02 0A 00..     pair: slot 00, address, auth 02, entropy 10
<- 10 FF 82 C1 00 00 00                               write ack
<- 10 FF 53 02 00 00 00                               discovery ended (status 02, no error)
<- 11 FF 54 00 00 95 8D 20 02 F9 D7 00 ..             pairing in progress
<- 11 FF 4D 06 30 30 30 35 38 39 95 8D 20 02 F9 D7 .. passkey "000589"
<- 11 FF 4E 00 95 8D 20 02 F9 D7 ..                   passkey entry started
<- 11 FF 4E 01 95 8D 20 02 F9 D7 ..   (x10)           one per click
<- 11 FF 4E 04 95 8D 20 02 F9 D7 ..                   both buttons: entry done
<- 11 FF 54 02 00 95 8D 20 02 F9 D7 02 ..             paired, slot 2
```

- Slot `00` in the pair write let the receiver pick a slot: it chose the
  free slot 2. Entropy 10 worked for a mouse.
- `0x53` status `02` ended discovery when pairing started.
- `0x54`: byte 3 status, byte 4 error (`00`), bytes 5-10 address, byte 11
  slot.
- `0x4D`: byte 3 `06` (number of digits), bytes 4-9 digits, bytes 10-15
  address.
- `0x4E`: byte 3 `00` = entry started, `01` = one key or click, `04` =
  entry finished; bytes 4-9 address.
- Pairing again a device the receiver already has **adds a new slot**:
  afterwards the receiver listed the mouse twice, slot 2 (channel 3,
  online) and slot 3 (its channel 1 pairing, offline while the mouse is
  on channel 3).

### Keyboard pairing, real capture (MX Keys S, receiver A)

Keyboard on its free channel 3 in pairing mode; the receiver already had
it in slot 1 (channel 1). `echo yes | boltline pair`, started before the
keyboard left channel 1, since it cannot type while pairing.

```
<- 10 01 41 10 41 78 B3                               slot 1 (the keyboard) link lost
<- 11 FF 4F 00 00 00 10 01 78 B3 BF F3 C4 88 7C DC 01 01 01 CA   info: kind 01, wpid B378, auth 01
-> 11 FF 82 C1 01 00 BF F3 C4 88 7C DC 01 14 00..     pair: auth 01, entropy 20
<- 10 FF 82 C1 00 00 00                               write ack
<- 10 FF 53 02 00 00 00                               discovery ended
<- 11 FF 54 00 00 BF F3 C4 88 7C DC 00 ..             pairing in progress
<- 11 FF 4D 06 32 37 31 38 32 31 BF F3 C4 88 7C DC .. passkey "271821"
<- 11 FF 4E 00 ..                                     entry started
<- 11 FF 4E 01 ..   (x6)                              one per digit
<- 11 FF 4E 04 ..                                     Enter: entry done
<- 11 FF 54 02 00 BF F3 C4 88 7C DC 02 ..             paired, slot 2
```

- Authentication byte `01` (bit `0x01` set: typed passkey) and entropy 20
  worked for a keyboard. Byte 17 of the info part is `01` here and `03`
  for the mouse.
- As with the mouse, the receiver added slot 2 and kept slot 1.

Entering the passkey:

- Keyboard: type the six digits on the device being paired, then Enter.
- Mouse: the six digits as a decimal number, written as a 10-bit binary
  number, most significant bit first; `1` = right click, `0` = left click;
  then press both buttons together.

### Unpairing

Long write register `0xC1` with byte 4 `03` and byte 5 = slot. Only that
slot is removed.

Real capture (receiver A, removing the duplicate mouse entry in slot 2;
the mouse stayed connected through slot 3):

```
-> 11 FF 82 C1 03 02 00..        unpair slot 2
<- 10 02 40 02 00 00 00          slot 2: device disconnection, byte 3 02 (unpaired)
<- 10 FF 82 C1 00 00 00          write ack
```

The notification `0x40` comes from the removed slot, before the write ack.
Afterwards `boltline list` showed only slots 1 and 3. Unpairing the
keyboard's duplicate slot 2 gave the same frames.

**Unpairing does not clear the device side.** After pairing on channel 3
and unpairing that slot, both devices still report channel 3 as having a
paired host (Hosts Info `0x1815`), although no receiver answers there:
`boltline switch 3 --dry-run` now accepts channel 3 for the keyboard and
the mouse, while before the test it refused it for the keyboard. Our
"paired host" check therefore cannot tell a stale channel from a live one.

Hosts Info descriptors after the test (function 2, page 0), the same on
keyboard and mouse:

| host | descriptor page 0 |
|---|---|
| 0 (channel 1, receiver A) | `00 a0 01 1b ea 03 88 54 e8` |
| 1 (channel 2, receiver B) | `01 a0 01 b9 4e e2 97 0c c3` |
| 2 (channel 3, stale) | `02 a0 01 1b ea 03 88 54 e8` |

The stale channel carries the same 6 bytes as channel 1: they identify the
receiver the channel was paired with. They are not the receiver serial
(register `0xFB` on receiver A reads the ASCII string `C69C50331E5AD4CA`).

Public sources (Solaar `e7304c4`, logiops `d3a6685`, Linux
`hid-logitech-hidpp.c`) document Hosts Info functions 0 (flags, host
count), 1 (`getHostInfo`), 3 (`getHostFriendlyName`) and 4
(`setHostFriendlyName`), but no function that deletes a host on the
device, and none of them clears the device side after unpairing. A delete
function may exist at a higher index; it is unconfirmed and must not be
called without a capture (for example from Options+ on Windows).

Safety rule built on this (`hidpp::switch::plan`, used by `boltline
switch` and `boltline daemon`): a target channel whose descriptor names the
same receiver as the device's current channel is refused, since it cannot
lead to another computer. If either descriptor is missing or of another
type, the rule does not apply and only the "paired" check remains.

### Open questions

Error values in `0x53`/`0x54` (only `00` seen), the full set of `0x54`
status values, and timeout units.

## Qtile IPC (desktop backend for Flow)

Qtile 0.37.1, read from its sources (`libqtile/ipc.py`,
`libqtile/command/interface.py`) and tested on PC1 (Qtile on X11).

- Socket: `$XDG_CACHE_HOME/qtile/qtilesocket.<display>`, where the display
  is `WAYLAND_DISPLAY`, else `DISPLAY`, else `wayland-0` or `:0` if present.
  Old sockets of past sessions stay in the directory and refuse
  connections.
- One request per connection: the client sends JSON
  `[selectors, command, args, kwargs, lifted]`, shuts down its write side,
  and reads the JSON reply `[status, result]` (`0` success, `1` error, `2`
  exception).
- `lifted` must be `true` from JSON: with `false`, commands that are not
  bound methods (such as `eval`) fail inside Qtile on the argument list and
  the reply is empty.
- `get_screens` (root): list of `{index, group, x, y, width, height, gaps}`.
  PC1: three 1920x1080 screens at x = 1920, 0, 3840.
- `eval` (root) returns the `repr` of the value as text:
  `self.core.get_mouse_position()` gives `"(2725, 428)"`, `self.core.name`
  gives `"x11"` (or `"wayland"`), `self.core.warp_pointer(x, y)` moves the
  pointer. Both backends implement these two core methods.
- A position query takes about 0.5 ms (median of 200, p95 0.9 ms).
- Verified with `boltline desktop` on PC1 (Qtile on X11, 3 screens) and PC2
  (Qtile on Wayland: `qtile (wayland)`, screens 1920x1080 at x = 1920 and
  0).
