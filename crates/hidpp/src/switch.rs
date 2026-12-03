//! Safety checks for Easy-Switch host changes.
//!
//! Switching to a channel without a paired host leaves the user without
//! input, so a switch is only allowed when every target device confirms
//! that the target channel is paired. A channel paired with the receiver
//! the device is using now is refused too: it cannot lead to another
//! computer, and after an unpair it is a stale entry nothing answers on.

use crate::device::{HostInfo, HostSlot};

/// What is known about one device before a switch.
#[derive(Debug, Clone)]
pub struct SwitchCandidate<'a> {
    pub name: &'a str,
    pub host: HostInfo,
    /// Pairing state per channel, `None` if it could not be read.
    pub slots: Option<Vec<HostSlot>>,
}

/// One validated device move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move<'a> {
    pub name: &'a str,
    /// Current channel, 0-based.
    pub from: u8,
    /// Target channel, 0-based.
    pub to: u8,
}

/// Reason a switch is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SwitchError {
    #[error("no device supports Easy-Switch (Change Host)")]
    NoDevices,
    #[error("channel {channel} does not exist on {device} (it has {count} channels)")]
    NoSuchChannel {
        device: String,
        channel: u8,
        count: u8,
    },
    #[error("cannot verify that channel {channel} is paired on {device}; refusing to switch")]
    Unverifiable { device: String, channel: u8 },
    #[error("channel {channel} has no paired host on {device}; refusing to switch")]
    NotPaired { device: String, channel: u8 },
    #[error(
        "channel {channel} on {device} is paired with the receiver it is using now, \
         so it does not lead to another computer; refusing to switch"
    )]
    SameReceiver { device: String, channel: u8 },
}

/// Validates switching every candidate to `channel` (1-based, as printed on
/// the keyboard). Devices already on that channel are skipped. Fails if any
/// device cannot safely switch: then nothing must be switched.
pub fn plan<'a>(
    candidates: &[SwitchCandidate<'a>],
    channel: u8,
) -> Result<Vec<Move<'a>>, SwitchError> {
    if candidates.is_empty() {
        return Err(SwitchError::NoDevices);
    }
    let mut moves = Vec::new();
    for c in candidates {
        if channel == 0 || channel > c.host.count {
            return Err(SwitchError::NoSuchChannel {
                device: c.name.to_owned(),
                channel,
                count: c.host.count,
            });
        }
        let to = channel - 1;
        let slot_of = |host: u8| {
            c.slots
                .as_ref()
                .and_then(|slots| slots.iter().find(|s| s.host == host))
        };
        let target = slot_of(to);
        match target.map(|s| s.paired) {
            None => {
                return Err(SwitchError::Unverifiable {
                    device: c.name.to_owned(),
                    channel,
                });
            }
            Some(false) => {
                return Err(SwitchError::NotPaired {
                    device: c.name.to_owned(),
                    channel,
                });
            }
            Some(true) => {}
        }
        if c.host.current != to {
            let current = slot_of(c.host.current).and_then(|s| s.receiver);
            let wanted = target.and_then(|s| s.receiver);
            if current.is_some() && current == wanted {
                return Err(SwitchError::SameReceiver {
                    device: c.name.to_owned(),
                    channel,
                });
            }
            moves.push(Move {
                name: c.name,
                from: c.host.current,
                to,
            });
        }
    }
    Ok(moves)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots(paired: &[bool]) -> Option<Vec<HostSlot>> {
        Some(
            paired
                .iter()
                .enumerate()
                .map(|(i, &p)| HostSlot {
                    host: i as u8,
                    paired: p,
                    bus: 5,
                    receiver: None,
                })
                .collect(),
        )
    }

    fn candidate<'a>(name: &'a str, current: u8, paired: &[bool]) -> SwitchCandidate<'a> {
        SwitchCandidate {
            name,
            host: HostInfo { count: 3, current },
            slots: slots(paired),
        }
    }

    #[test]
    fn plans_moves_for_all_devices_when_channel_is_paired() {
        let c = [
            candidate("MX Keys S", 0, &[true, true, false]),
            candidate("MX Master 3S", 0, &[true, true, false]),
        ];
        assert_eq!(
            plan(&c, 2).unwrap(),
            vec![
                Move {
                    name: "MX Keys S",
                    from: 0,
                    to: 1
                },
                Move {
                    name: "MX Master 3S",
                    from: 0,
                    to: 1
                },
            ]
        );
    }

    #[test]
    fn refuses_channel_without_paired_host() {
        let c = [candidate("MX Keys S", 0, &[true, true, false])];
        assert_eq!(
            plan(&c, 3).unwrap_err(),
            SwitchError::NotPaired {
                device: "MX Keys S".into(),
                channel: 3
            }
        );
    }

    #[test]
    fn refuses_everything_if_one_device_is_not_paired() {
        let c = [
            candidate("MX Keys S", 0, &[true, true, false]),
            candidate("MX Master 3S", 0, &[true, false, false]),
        ];
        assert!(matches!(
            plan(&c, 2),
            Err(SwitchError::NotPaired { device, .. }) if device == "MX Master 3S"
        ));
    }

    #[test]
    fn refuses_when_pairing_state_is_unknown() {
        let c = [SwitchCandidate {
            name: "Old mouse",
            host: HostInfo {
                count: 3,
                current: 0,
            },
            slots: None,
        }];
        assert!(matches!(plan(&c, 2), Err(SwitchError::Unverifiable { .. })));
    }

    #[test]
    fn refuses_out_of_range_channels() {
        let c = [candidate("MX Keys S", 0, &[true, true, false])];
        assert!(matches!(
            plan(&c, 0),
            Err(SwitchError::NoSuchChannel { .. })
        ));
        assert!(matches!(
            plan(&c, 4),
            Err(SwitchError::NoSuchChannel { .. })
        ));
    }

    #[test]
    fn skips_devices_already_on_target_channel() {
        let c = [
            candidate("MX Keys S", 1, &[true, true, false]),
            candidate("MX Master 3S", 0, &[true, true, false]),
        ];
        let moves = plan(&c, 2).unwrap();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].name, "MX Master 3S");
    }

    const RECEIVER_A: [u8; 6] = [0x1b, 0xea, 0x03, 0x88, 0x54, 0xe8];
    const RECEIVER_B: [u8; 6] = [0xb9, 0x4e, 0xe2, 0x97, 0x0c, 0xc3];

    /// Real state after pairing on channel 3 and unpairing it again:
    /// channel 3 still names receiver A, like channel 1.
    fn stale_candidate(name: &str) -> SwitchCandidate<'_> {
        let receivers = [RECEIVER_A, RECEIVER_B, RECEIVER_A];
        SwitchCandidate {
            name,
            host: HostInfo {
                count: 3,
                current: 0,
            },
            slots: Some(
                receivers
                    .iter()
                    .enumerate()
                    .map(|(i, r)| HostSlot {
                        host: i as u8,
                        paired: true,
                        bus: 5,
                        receiver: Some(*r),
                    })
                    .collect(),
            ),
        }
    }

    #[test]
    fn refuses_channel_paired_with_the_current_receiver() {
        let c = [
            stale_candidate("MX Keys S"),
            stale_candidate("MX Master 3S"),
        ];
        assert_eq!(
            plan(&c, 3).unwrap_err(),
            SwitchError::SameReceiver {
                device: "MX Keys S".into(),
                channel: 3
            }
        );
        assert_eq!(
            SwitchError::SameReceiver {
                device: "MX Keys S".into(),
                channel: 3
            }
            .to_string(),
            "channel 3 on MX Keys S is paired with the receiver it is using now, \
             so it does not lead to another computer; refusing to switch"
        );
    }

    #[test]
    fn allows_channel_paired_with_another_receiver() {
        let c = [
            stale_candidate("MX Keys S"),
            stale_candidate("MX Master 3S"),
        ];
        assert_eq!(plan(&c, 2).unwrap().len(), 2);
    }

    #[test]
    fn refuses_without_devices() {
        assert_eq!(plan(&[], 1).unwrap_err(), SwitchError::NoDevices);
    }

    /// All three channels paired, naming the given receivers.
    fn with_receivers(name: &str, current: u8, r: [Option<[u8; 6]>; 3]) -> SwitchCandidate<'_> {
        SwitchCandidate {
            name,
            host: HostInfo { count: 3, current },
            slots: Some(
                r.iter()
                    .enumerate()
                    .map(|(i, r)| HostSlot {
                        host: i as u8,
                        paired: true,
                        bus: 5,
                        receiver: *r,
                    })
                    .collect(),
            ),
        }
    }

    const A: Option<[u8; 6]> = Some(RECEIVER_A);
    const B: Option<[u8; 6]> = Some(RECEIVER_B);

    #[test]
    fn already_on_target_is_skipped_not_refused() {
        let c = [with_receivers("K", 0, [A, B, A])];
        assert!(plan(&c, 1).unwrap().is_empty());
    }

    #[test]
    fn unknown_descriptor_falls_back_to_paired_check() {
        let current_unknown = [with_receivers("K", 0, [None, B, A])];
        assert_eq!(plan(&current_unknown, 3).unwrap().len(), 1);
        let target_unknown = [with_receivers("K", 0, [A, B, None])];
        assert_eq!(plan(&target_unknown, 3).unwrap().len(), 1);
        let mut current_missing = with_receivers("K", 0, [A, B, A]);
        current_missing.slots.as_mut().unwrap().remove(0);
        assert_eq!(plan(&[current_missing], 3).unwrap().len(), 1);
    }

    #[test]
    fn later_device_on_same_receiver_refuses_all() {
        let c = [
            with_receivers("K", 0, [A, B, B]),
            with_receivers("M", 0, [A, B, A]),
        ];
        assert_eq!(
            plan(&c, 3).unwrap_err(),
            SwitchError::SameReceiver {
                device: "M".into(),
                channel: 3
            }
        );
    }

    #[test]
    fn not_paired_wins_over_same_receiver() {
        let mut k = with_receivers("K", 0, [A, B, A]);
        k.slots.as_mut().unwrap()[2].paired = false;
        assert!(matches!(plan(&[k], 3), Err(SwitchError::NotPaired { .. })));
    }
}
