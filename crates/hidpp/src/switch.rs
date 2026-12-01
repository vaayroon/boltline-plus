//! Safety checks for Easy-Switch host changes.
//!
//! Switching to a channel without a paired host leaves the user without
//! input, so a switch is only allowed when every target device confirms
//! that the target channel is paired.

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
        let paired = c
            .slots
            .as_ref()
            .and_then(|slots| slots.iter().find(|s| s.host == to))
            .map(|s| s.paired);
        match paired {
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

    #[test]
    fn refuses_without_devices() {
        assert_eq!(plan(&[], 1).unwrap_err(), SwitchError::NoDevices);
    }
}
