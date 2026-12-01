# HID++ protocol notes

Clean-room notes on the Logitech HID++ protocol as observed on our own
hardware. Sources: public protocol knowledge (Solaar, logiops used as
references for understanding only, no code copied) and real device replies.

## Test hardware

| Device | Connection | Notes |
|---|---|---|
| Logi Bolt receiver | USB `046d:c548` | Linux driver: `hid-generic` (no `logitech-dj` split) |
| MX Keys S | Bolt | |
| MX Master 3S | Bolt | |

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
