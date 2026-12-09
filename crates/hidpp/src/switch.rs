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
    #[error("no channel of {device} leads to the paired computer; refusing to switch")]
    NoPeerChannel { device: String },
    #[error(
        "several channels of {device} may lead to the paired computer ({channels:?}); refusing to switch"
    )]
    AmbiguousPeerChannel { device: String, channels: Vec<u8> },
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

/// Receiver the device is using now, from its current channel's descriptor.
pub fn current_receiver(candidate: &SwitchCandidate<'_>) -> Option<[u8; 6]> {
    candidate
        .slots
        .as_ref()?
        .iter()
        .find(|s| s.host == candidate.host.current)
        .and_then(|s| s.receiver)
}

/// The channel (1-based) of `candidate` that leads to the paired computer.
///
/// With `peer_receivers` (receivers the peer reported as its own), it is the
/// only paired channel with one of them. Without them, it is the only paired
/// channel whose receiver is known and differs from the current one. No
/// match or several matches refuse.
pub fn peer_channel(
    candidate: &SwitchCandidate<'_>,
    peer_receivers: &[[u8; 6]],
) -> Result<u8, SwitchError> {
    let none = || SwitchError::NoPeerChannel {
        device: candidate.name.to_owned(),
    };
    let slots = candidate.slots.as_ref().ok_or_else(none)?;
    let current = current_receiver(candidate);
    let matches: Vec<u8> = slots
        .iter()
        .filter(|s| s.paired)
        .filter(|s| match s.receiver {
            None => false,
            Some(r) if !peer_receivers.is_empty() => peer_receivers.contains(&r),
            Some(r) => current.is_some_and(|c| c != r),
        })
        .map(|s| s.host + 1)
        .collect();
    match matches.as_slice() {
        [] => Err(none()),
        [one] => Ok(*one),
        _ => Err(SwitchError::AmbiguousPeerChannel {
            device: candidate.name.to_owned(),
            channels: matches,
        }),
    }
}

/// Validates moving every candidate to its own channel towards the paired
/// computer, with the same checks as [`plan`]. The channel is the one the
/// peer reported for that device in `peer_channels` (device name, 1-based
/// channel: the channel the device used while connected to the peer), or
/// else the one found by [`peer_channel`].
/// Fails if any device cannot switch: then nothing must be switched.
pub fn plan_to_peer<'a>(
    candidates: &[SwitchCandidate<'a>],
    peer_receivers: &[[u8; 6]],
    peer_channels: &[(String, u8)],
) -> Result<Vec<Move<'a>>, SwitchError> {
    if candidates.is_empty() {
        return Err(SwitchError::NoDevices);
    }
    let mut moves = Vec::new();
    for c in candidates {
        // Routes are keyed by device name: only use one when the name is
        // unique on both sides. Names are compared ignoring case: receivers
        // and devices spell them differently ("MX KEYS S").
        let same = |a: &str| a.eq_ignore_ascii_case(c.name);
        let reported = match (
            candidates.iter().filter(|o| same(o.name)).count(),
            peer_channels
                .iter()
                .filter(|(device, _)| same(device))
                .collect::<Vec<_>>()
                .as_slice(),
        ) {
            (1, [(_, channel)]) => Some(*channel),
            _ => None,
        };
        let channel = match reported {
            Some(channel) => channel,
            None => match peer_channel(c, peer_receivers) {
                // A device the peer never reported (asleep, off or on this
                // computer while both daemons started), with a stale channel
                // for the peer's receiver: the channel every reported device
                // uses decides, if it is one of them.
                Err(SwitchError::AmbiguousPeerChannel { device, channels }) => {
                    common_channel(peer_channels)
                        .filter(|ch| channels.contains(ch))
                        .ok_or(SwitchError::AmbiguousPeerChannel { device, channels })?
                }
                other => other?,
            },
        };
        if channel.checked_sub(1) == Some(c.host.current) {
            // The device is connected here, so its current receiver is this
            // computer's: a peer claiming it is wrong, and skipping the
            // device would move only part of them.
            return Err(SwitchError::NoPeerChannel {
                device: c.name.to_owned(),
            });
        }
        moves.extend(plan(std::slice::from_ref(c), channel)?);
    }
    Ok(moves)
}

/// The channel every reported route uses, if they all agree.
fn common_channel(peer_channels: &[(String, u8)]) -> Option<u8> {
    let (_, first) = peer_channels.first()?;
    peer_channels
        .iter()
        .all(|(_, ch)| ch == first)
        .then_some(*first)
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

    const RX_A: [u8; 6] = [0x1b, 0xea, 0x03, 0x88, 0x54, 0xe8];
    const RX_B: [u8; 6] = [0xb9, 0x4e, 0xe2, 0x97, 0x0c, 0xc3];
    const RX_C: [u8; 6] = [1, 2, 3, 4, 5, 6];

    /// Channels with their receiver (`None` = not paired).
    fn channels_to<'a>(
        name: &'a str,
        current: u8,
        receivers: &[Option<[u8; 6]>],
    ) -> SwitchCandidate<'a> {
        SwitchCandidate {
            name,
            host: HostInfo {
                count: receivers.len() as u8,
                current,
            },
            slots: Some(
                receivers
                    .iter()
                    .enumerate()
                    .map(|(i, r)| HostSlot {
                        host: i as u8,
                        paired: r.is_some(),
                        bus: 5,
                        receiver: *r,
                    })
                    .collect(),
            ),
        }
    }

    #[test]
    fn current_receiver_comes_from_the_current_channel() {
        assert_eq!(
            current_receiver(&channels_to("k", 1, &[Some(RX_A), Some(RX_B), None])),
            Some(RX_B)
        );
        assert_eq!(current_receiver(&candidate("k", 0, &[true, true])), None);
    }

    #[test]
    fn peer_channel_is_the_one_paired_with_a_receiver_of_the_peer() {
        let c = channels_to("k", 0, &[Some(RX_A), Some(RX_C), Some(RX_B)]);
        assert_eq!(peer_channel(&c, &[RX_B]), Ok(3));
        assert_eq!(
            peer_channel(&c, &[[9; 6]]),
            Err(SwitchError::NoPeerChannel { device: "k".into() })
        );
    }

    #[test]
    fn without_peer_receivers_the_only_other_receiver_is_used() {
        assert_eq!(
            peer_channel(&channels_to("k", 0, &[Some(RX_A), Some(RX_B), None]), &[]),
            Ok(2)
        );
        // A stale channel of the current receiver is not another computer.
        assert_eq!(
            peer_channel(
                &channels_to("k", 0, &[Some(RX_A), Some(RX_B), Some(RX_A)]),
                &[]
            ),
            Ok(2)
        );
        assert_eq!(
            peer_channel(
                &channels_to("k", 0, &[Some(RX_A), Some(RX_B), Some(RX_C)]),
                &[]
            ),
            Err(SwitchError::AmbiguousPeerChannel {
                device: "k".into(),
                channels: vec![2, 3]
            })
        );
        assert_eq!(
            peer_channel(&channels_to("k", 0, &[Some(RX_A), None, None]), &[]),
            Err(SwitchError::NoPeerChannel { device: "k".into() })
        );
        // Without receiver identities nothing can be told apart.
        assert_eq!(
            peer_channel(&candidate("k", 0, &[true, true, false]), &[]),
            Err(SwitchError::NoPeerChannel { device: "k".into() })
        );
    }

    #[test]
    fn peer_channel_needs_the_pairing_state() {
        let c = SwitchCandidate {
            name: "k",
            host: HostInfo {
                count: 3,
                current: 0,
            },
            slots: None,
        };
        assert!(matches!(
            peer_channel(&c, &[RX_B]),
            Err(SwitchError::NoPeerChannel { .. })
        ));
    }

    #[test]
    fn plan_to_peer_moves_each_device_to_its_own_channel() {
        let c = [
            channels_to("MX Keys S", 0, &[Some(RX_A), Some(RX_B), None]),
            channels_to("MX Master 3S", 0, &[Some(RX_A), None, Some(RX_B)]),
        ];
        assert_eq!(
            plan_to_peer(&c, &[RX_B], &[]).unwrap(),
            vec![
                Move {
                    name: "MX Keys S",
                    from: 0,
                    to: 1
                },
                Move {
                    name: "MX Master 3S",
                    from: 0,
                    to: 2
                },
            ]
        );
    }

    /// The keyboard after the pairing tests: channel 3 still names
    /// receiver A, but only channel 1 really reaches it. Seen from the other
    /// computer (receiver B, channel 2), the receiver alone is ambiguous;
    /// the channel the peer reported decides.
    #[test]
    fn plan_to_peer_uses_the_channel_the_peer_reported() {
        let c = [channels_to(
            "MX Keys S",
            1,
            &[Some(RX_A), Some(RX_B), Some(RX_A)],
        )];
        assert!(matches!(
            plan_to_peer(&c, &[RX_A], &[]),
            Err(SwitchError::AmbiguousPeerChannel { .. })
        ));
        assert_eq!(
            plan_to_peer(&c, &[RX_A], &[("MX Keys S".into(), 1)]).unwrap(),
            vec![Move {
                name: "MX Keys S",
                from: 1,
                to: 0
            }]
        );
        // Another device's report only breaks a tie between the candidate
        // channels (1 and 3); channel 2 is not one of them.
        assert!(plan_to_peer(&c, &[RX_A], &[("MX Master 3S".into(), 2)]).is_err());
    }

    #[test]
    fn reported_channels_are_ignored_for_names_that_are_not_unique() {
        let two = [
            channels_to("k", 1, &[Some(RX_A), Some(RX_B), None]),
            channels_to("k", 1, &[None, Some(RX_B), Some(RX_A)]),
        ];
        // Each keyboard goes to its own receiver-A channel, not the reported one.
        assert_eq!(
            plan_to_peer(&two, &[RX_A], &[("k".into(), 1)]).unwrap(),
            vec![
                Move {
                    name: "k",
                    from: 1,
                    to: 0
                },
                Move {
                    name: "k",
                    from: 1,
                    to: 2
                },
            ]
        );
        let one = [channels_to("k", 1, &[Some(RX_A), Some(RX_B), Some(RX_A)])];
        assert!(matches!(
            plan_to_peer(&one, &[RX_A], &[("k".into(), 1), ("k".into(), 3)]),
            Err(SwitchError::AmbiguousPeerChannel { .. })
        ));
    }

    #[test]
    fn reported_channel_still_goes_through_the_safety_checks() {
        let c = [channels_to("k", 1, &[None, Some(RX_B), Some(RX_A)])];
        assert!(matches!(
            plan_to_peer(&c, &[], &[("k".into(), 1)]),
            Err(SwitchError::NotPaired { .. })
        ));
        assert!(matches!(
            plan_to_peer(&c, &[], &[("k".into(), 2)]),
            Err(SwitchError::NoPeerChannel { .. })
        ));
        assert!(matches!(
            plan_to_peer(&c, &[], &[("k".into(), 9)]),
            Err(SwitchError::NoSuchChannel { .. })
        ));
        let stale = [channels_to("k", 0, &[Some(RX_A), Some(RX_B), Some(RX_A)])];
        assert!(matches!(
            plan_to_peer(&stale, &[], &[("k".into(), 3)]),
            Err(SwitchError::SameReceiver { .. })
        ));
    }

    #[test]
    fn plan_to_peer_matches_reported_names_ignoring_case() {
        // Channel 3 is a stale entry for the peer's receiver (after an
        // unpair); the route says channel 2.
        let kb = channels_to("MX Keys S", 0, &[Some(RX_A), Some(RX_B), Some(RX_B)]);
        // Another device uses channel 3, so only the name decides.
        let routes = vec![("MX KEYS S".to_owned(), 2), ("Pen".to_owned(), 3)];
        let moves = plan_to_peer(&[kb], &[RX_B], &routes).unwrap();
        assert_eq!(moves[0].to, 1);
    }

    #[test]
    fn plan_to_peer_without_a_route_takes_the_channel_the_other_routes_use() {
        // The mouse was never reported (asleep, off or here while both
        // daemons started): channels 1 and 3 both name the peer's receiver.
        // The keyboard's route says channel 1, so the mouse goes there too.
        let kb = channels_to("MX Keys S", 1, &[Some(RX_B), Some(RX_A), Some(RX_B)]);
        let mouse = channels_to("MX Master 3S", 1, &[Some(RX_B), Some(RX_A), Some(RX_B)]);
        let routes = vec![("MX Keys S".to_owned(), 1)];
        let moves = plan_to_peer(&[kb, mouse], &[RX_B], &routes).unwrap();
        assert_eq!(moves.iter().map(|m| m.to).collect::<Vec<_>>(), vec![0, 0]);
        // Routes that disagree decide nothing: still refused.
        let mouse = channels_to("MX Master 3S", 1, &[Some(RX_B), Some(RX_A), Some(RX_B)]);
        let mixed = vec![("A".to_owned(), 1), ("B".to_owned(), 3)];
        assert!(matches!(
            plan_to_peer(&[mouse], &[RX_B], &mixed),
            Err(SwitchError::AmbiguousPeerChannel { .. })
        ));
        // No route at all: still refused.
        let mouse = channels_to("MX Master 3S", 1, &[Some(RX_B), Some(RX_A), Some(RX_B)]);
        assert!(matches!(
            plan_to_peer(&[mouse], &[RX_B], &[]),
            Err(SwitchError::AmbiguousPeerChannel { .. })
        ));
    }

    #[test]
    fn plan_to_peer_refuses_everything_if_one_device_cannot_go() {
        let c = [
            channels_to("MX Keys S", 0, &[Some(RX_A), Some(RX_B), None]),
            channels_to("MX Master 3S", 0, &[Some(RX_A), None, None]),
        ];
        assert!(matches!(
            plan_to_peer(&c, &[RX_B], &[]),
            Err(SwitchError::NoPeerChannel { device }) if device == "MX Master 3S"
        ));
        assert_eq!(plan_to_peer(&[], &[RX_B], &[]), Err(SwitchError::NoDevices));
    }

    #[test]
    fn plan_to_peer_refuses_when_the_peer_claims_the_current_receiver() {
        // A device connected here uses this computer's receiver; a peer
        // claiming it is wrong data, and skipping the device would move
        // only part of them (verifier note N1).
        let c = [
            channels_to("k", 1, &[Some(RX_A), Some(RX_B)]),
            channels_to("m", 0, &[Some(RX_B), Some(RX_A)]),
        ];
        assert_eq!(
            plan_to_peer(&c, &[RX_B], &[]),
            Err(SwitchError::NoPeerChannel { device: "k".into() })
        );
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

    #[test]
    fn probe_plan_to_peer_never_moves_only_part_of_the_devices() {
        let c = [
            channels_to("MX Keys S", 0, &[Some(RX_A), None, None]),
            channels_to("MX Master 3S", 0, &[Some(RX_A), Some(RX_B), None]),
        ];
        let r = plan_to_peer(&c, &[RX_A, RX_B], &[]);
        assert!(r.is_err(), "partial hand-over planned: {r:?}");
    }

    /// Verifier probe (S4): fallback with three channels.
    #[test]
    fn probe_fallback_with_three_channels() {
        // Third channel paired over Bluetooth (no receiver identity): ignored.
        assert_eq!(
            peer_channel(&channels_to("k", 0, &[Some(RX_A), Some(RX_B), None]), &[]),
            Ok(2)
        );
        // Current channel not 0.
        assert_eq!(
            peer_channel(&channels_to("k", 2, &[Some(RX_B), None, Some(RX_A)]), &[]),
            Ok(1)
        );
        // Unknown current receiver: refuse.
        let mut c = channels_to("k", 0, &[Some(RX_A), Some(RX_B), None]);
        c.slots.as_mut().unwrap()[0].receiver = None;
        assert!(peer_channel(&c, &[]).is_err());
        // Peer list names a channel that is not paired: refuse.
        let mut c = channels_to("k", 0, &[Some(RX_A), Some(RX_B), None]);
        c.slots.as_mut().unwrap()[1].paired = false;
        assert!(plan_to_peer(&[c], &[RX_B], &[]).is_err());
    }
}
