//! Easy-Switch synchronisation: when one device leaves for another host
//! with its Easy-Switch key, move the other devices to the same host.
//!
//! Only devices behind the same HID++ interface (one receiver) are handled.
//! Every follow goes through [`crate::switch::plan`], so nothing moves
//! unless all other online devices confirm the target host is paired.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use crate::channel::Channel;
use crate::device::Device;
use crate::error::Error;
use crate::feature::id;
use crate::notification::{parse_connection, parse_host_change};
use crate::switch::{SwitchCandidate, SwitchError, plan};
use crate::transport::Transport;

/// A device to keep in sync.
#[derive(Debug, Clone)]
pub struct TrackedDevice {
    /// Device index (receiver slot).
    pub index: u8,
    pub name: String,
    /// Whether the device is connected to this host now. Offline devices
    /// are prepared when they connect.
    pub online: bool,
}

/// A host change sent (or planned, in dry-run mode) to follow another device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowMove {
    pub device: String,
    /// Current host, 0-based.
    pub from: u8,
    /// Target host, 0-based.
    pub to: u8,
}

/// Something the follower observed or did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A tracked device (receiver slot `index`) connected to or
    /// disconnected from this host.
    Connection {
        device: String,
        index: u8,
        link_up: bool,
    },
    /// A tracked device announced it is leaving for `target` (0-based).
    HostChange { device: String, target: u8 },
    /// The other devices were moved (or would be, in dry-run mode).
    Followed {
        moves: Vec<FollowMove>,
        dry_run: bool,
    },
    /// No other device is online here, or all are already on the target.
    NothingToFollow,
    /// The safety check refused the follow; nothing was moved.
    Refused(SwitchError),
}

/// After a failed Change Host lookup, wait this long before trying again
/// on the device's next report (link-up always retries).
const PREPARE_RETRY: Duration = Duration::from_secs(5);

struct State {
    name: String,
    features: HashMap<u16, Option<u8>>,
    /// Set after a failed lookup: no new attempt from reports before this.
    retry_after: Option<Instant>,
    /// Link state last reported. Lookups make the receiver announce every
    /// device again; an unchanged state is not reported twice.
    online: bool,
}

/// Watches one HID++ interface and makes devices follow each other.
pub struct Follower<T> {
    channel: Channel<T>,
    devices: BTreeMap<u8, State>,
    dry_run: bool,
}

impl<T: Transport> Follower<T> {
    /// Tracks `devices` on `channel`. In dry-run mode moves are reported
    /// but never sent.
    pub fn new(channel: Channel<T>, devices: Vec<TrackedDevice>, dry_run: bool) -> Self {
        let mut follower = Self {
            channel,
            devices: devices
                .iter()
                .map(|d| {
                    (
                        d.index,
                        State {
                            name: d.name.clone(),
                            features: HashMap::new(),
                            retry_after: None,
                            online: d.online,
                        },
                    )
                })
                .collect(),
            dry_run,
        };
        for d in devices.iter().filter(|d| d.online) {
            follower.prepare(d.index);
        }
        follower
    }

    /// Waits up to `timeout` for the next message and reacts to it.
    pub fn poll(&mut self, timeout: Duration) -> Result<Vec<Event>, Error> {
        let Some(msg) = self.channel.next_message(timeout)? else {
            return Ok(Vec::new());
        };
        let index = msg.device_index();
        let Some(state) = self.devices.get(&index) else {
            return Ok(Vec::new());
        };
        let device = state.name.clone();
        if let Some(c) = parse_connection(&msg) {
            if c.link_up && self.change_host_index(index).is_none() {
                self.prepare(index);
            }
            let changed = self
                .devices
                .get_mut(&index)
                .is_some_and(|s| std::mem::replace(&mut s.online, c.link_up) != c.link_up);
            if !changed {
                return Ok(Vec::new());
            }
            return Ok(vec![Event::Connection {
                device,
                index,
                link_up: c.link_up,
            }]);
        }
        if self.change_host_index(index).is_none() && self.may_retry(index) {
            // Connected before this follower started listening (its link-up
            // notification was missed): prepare it on its first message.
            // Unsupported devices hit the feature cache, not the device.
            self.prepare(index);
        }
        let Some(change) = self
            .change_host_index(index)
            .and_then(|fi| parse_host_change(&msg, fi))
        else {
            return Ok(Vec::new());
        };
        let outcome = self.follow(index, change.target);
        Ok(vec![
            Event::HostChange {
                device,
                target: change.target,
            },
            outcome,
        ])
    }

    fn change_host_index(&self, index: u8) -> Option<u8> {
        self.devices
            .get(&index)
            .and_then(|s| s.features.get(&id::CHANGE_HOST).copied().flatten())
    }

    /// Resolves the Change Host feature index so events can be recognised.
    fn prepare(&mut self, index: u8) {
        let result = self.with_device(index, |d| d.feature_index(id::CHANGE_HOST));
        let retry_after = match result {
            Ok(_) => None,
            Err(e) => {
                if e.is_device_away() {
                    tracing::debug!(index, error = %e, "cannot resolve Change Host");
                } else {
                    tracing::warn!(index, error = %e, "cannot resolve Change Host");
                }
                Some(Instant::now() + PREPARE_RETRY)
            }
        };
        if let Some(state) = self.devices.get_mut(&index) {
            state.retry_after = retry_after;
        }
    }

    fn may_retry(&self, index: u8) -> bool {
        self.devices
            .get(&index)
            .and_then(|s| s.retry_after)
            .is_none_or(|t| Instant::now() >= t)
    }

    fn with_device<R>(
        &mut self,
        index: u8,
        f: impl FnOnce(&mut Device<'_, T>) -> Result<R, Error>,
    ) -> Result<R, Error> {
        let state = self.devices.get_mut(&index).expect("tracked device");
        let mut device = Device::with_features(
            &mut self.channel,
            index,
            std::mem::take(&mut state.features),
        );
        let result = f(&mut device);
        state.features = device.into_features();
        result
    }

    /// Moves every other online device to `target` (0-based).
    fn follow(&mut self, origin: u8, target: u8) -> Event {
        let others: Vec<u8> = self
            .devices
            .keys()
            .copied()
            .filter(|&i| i != origin)
            .collect();
        let mut known = Vec::new();
        for index in others {
            let host = match self.with_device(index, |d| d.host_info()) {
                Ok(h) => h,
                Err(e) => {
                    // Away, asleep or without Easy-Switch: nothing to move.
                    tracing::debug!(index, error = %e, "skipping device");
                    continue;
                }
            };
            let slots = self
                .with_device(index, |d| d.host_slots())
                .map_err(|e| warn_unless_away(index, &e, "cannot read host slots"))
                .ok();
            known.push((index, self.devices[&index].name.clone(), host, slots));
        }
        if known.is_empty() {
            return Event::NothingToFollow;
        }
        let candidates: Vec<SwitchCandidate<'_>> = known
            .iter()
            .map(|(_, name, host, slots)| SwitchCandidate {
                name,
                host: *host,
                slots: slots.clone(),
            })
            .collect();
        let moves = match plan(&candidates, target.saturating_add(1)) {
            Ok(m) if m.is_empty() => return Event::NothingToFollow,
            Ok(m) => m,
            Err(e) => return Event::Refused(e),
        };
        let moves: Vec<FollowMove> = moves
            .iter()
            .map(|m| FollowMove {
                device: m.name.to_owned(),
                from: m.from,
                to: m.to,
            })
            .collect();
        if !self.dry_run {
            for m in &moves {
                let index = known
                    .iter()
                    .find(|k| k.1 == m.device)
                    .map(|k| k.0)
                    .expect("move comes from known devices");
                if let Err(e) = self.with_device(index, |d| d.set_current_host(m.to)) {
                    tracing::warn!(index, error = %e, "cannot switch device");
                }
            }
        }
        Event::Followed {
            moves,
            dry_run: self.dry_run,
        }
    }
}

/// Polls every follower in turn, `slice` at a time, passing each event to
/// `on_event` with the position of the follower in `followers`, until one
/// of them fails (for example because its receiver was unplugged). Returns
/// that error so the caller can rediscover.
/// Returns [`Error::NothingToWatch`] at once when `followers` is empty.
pub fn watch<T: Transport>(
    followers: &mut [Follower<T>],
    slice: Duration,
    mut on_event: impl FnMut(usize, &Event),
) -> Error {
    if followers.is_empty() {
        return Error::NothingToWatch;
    }
    loop {
        for (i, f) in followers.iter_mut().enumerate() {
            match f.poll(slice) {
                Ok(events) => events.iter().for_each(|e| on_event(i, e)),
                Err(e) => return e,
            }
        }
    }
}

/// Logs `what` as a warning, or at debug level when the device is simply
/// not connected (it left between two reads).
fn warn_unless_away(index: u8, e: &Error, what: &str) {
    if e.is_device_away() {
        tracing::debug!(index, error = %e, "{what}");
    } else {
        tracing::warn!(index, error = %e, "{what}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::tests::MockTransport;

    const KEYBOARD: u8 = 1;
    const MOUSE: u8 = 3;
    /// Change Host / Hosts Info feature indexes on the mouse.
    const MOUSE_CH: u8 = 0x0b;
    const MOUSE_HI: u8 = 0x0c;

    fn long(bytes: &[u8]) -> Vec<u8> {
        let mut v = bytes.to_vec();
        v.resize(20, 0);
        v
    }

    fn devices(mouse_online: bool) -> Vec<TrackedDevice> {
        vec![
            TrackedDevice {
                index: KEYBOARD,
                name: "MX Keys S".into(),
                online: true,
            },
            TrackedDevice {
                index: MOUSE,
                name: "MX Master 3S".into(),
                online: mouse_online,
            },
        ]
    }

    /// Replies to `Follower::new` resolving Change Host on both devices.
    fn startup(mock: &mut MockTransport) {
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x00, 0x0a, 0x0a]));
        mock.reads
            .push_back(long(&[0x11, MOUSE, 0x00, 0x0a, MOUSE_CH]));
    }

    const RECEIVER_A: [u8; 6] = [0x1b, 0xea, 0x03, 0x88, 0x54, 0xe8];
    const RECEIVER_B: [u8; 6] = [0xb9, 0x4e, 0xe2, 0x97, 0x0c, 0xc3];

    /// Keyboard Easy-Switch event (real capture), then the mouse replies to
    /// getHostInfo (3 hosts, on host 0) and Hosts Info with `paired`.
    fn keyboard_leaves_for_host_1(mock: &mut MockTransport, paired: [bool; 3]) {
        keyboard_leaves_for(mock, 1, paired, [RECEIVER_A, RECEIVER_B, RECEIVER_A]);
    }

    /// Like [`keyboard_leaves_for_host_1`], for any target host, with the
    /// receiver each paired mouse channel names in its host descriptor.
    fn keyboard_leaves_for(
        mock: &mut MockTransport,
        target: u8,
        paired: [bool; 3],
        receivers: [[u8; 6]; 3],
    ) {
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x0a, 0x00, 0x00, target]));
        mock.reads
            .push_back(long(&[0x11, MOUSE, MOUSE_CH, 0x0a, 0x03, 0x00]));
        mock.reads
            .push_back(long(&[0x11, MOUSE, MOUSE_CH, 0x0a, 0x03, 0x00]));
        mock.reads
            .push_back(long(&[0x11, MOUSE, 0x00, 0x0a, MOUSE_HI]));
        push_hosts(mock, MOUSE, MOUSE_HI, paired, receivers);
    }

    /// Hosts Info replies of one device: getHostInfo per host and, for
    /// paired hosts, getHostDescriptor naming `receivers[host]`.
    fn push_hosts(
        mock: &mut MockTransport,
        index: u8,
        feature: u8,
        paired: [bool; 3],
        receivers: [[u8; 6]; 3],
    ) {
        for (host, p) in paired.iter().enumerate() {
            mock.reads.push_back(long(&[
                0x11, index, feature, 0x1a, host as u8, *p as u8, 0x05,
            ]));
            if *p {
                let mut descriptor = vec![0x11, index, feature, 0x2a, host as u8, 0xa0, 0x01];
                descriptor.extend_from_slice(&receivers[host]);
                mock.reads.push_back(long(&descriptor));
            }
        }
    }

    fn follower(mock: MockTransport, mouse_online: bool, dry_run: bool) -> Follower<MockTransport> {
        let ch = Channel::new(mock)
            .with_timeout(Duration::from_millis(20))
            .with_sw_id(crate::device::SW_ID);
        Follower::new(ch, devices(mouse_online), dry_run)
    }

    /// setCurrentHost request as sent (short report).
    fn set_current_host(index: u8, feature: u8, host: u8) -> Vec<u8> {
        vec![0x10, index, feature, 0x1a, host, 0x00, 0x00]
    }

    fn written(f: &Follower<MockTransport>) -> &[Vec<u8>] {
        &f.channel.transport().written
    }

    #[test]
    fn refuses_to_follow_to_channel_of_the_same_receiver() {
        // Mouse channel 3 still names receiver A after an unpair.
        let mut mock = MockTransport::default();
        startup(&mut mock);
        keyboard_leaves_for(
            &mut mock,
            2,
            [true, true, true],
            [RECEIVER_A, RECEIVER_B, RECEIVER_A],
        );
        let mut f = follower(mock, true, false);

        let events = f.poll(Duration::from_millis(20)).unwrap();

        assert_eq!(
            events,
            vec![
                Event::HostChange {
                    device: "MX Keys S".into(),
                    target: 2
                },
                Event::Refused(SwitchError::SameReceiver {
                    device: "MX Master 3S".into(),
                    channel: 3
                }),
            ]
        );
        assert!(
            !written(&f)
                .iter()
                .any(|w| w[..4] == set_current_host(MOUSE, MOUSE_CH, 2)[..4])
        );
    }

    #[test]
    fn mouse_follows_keyboard_to_paired_host() {
        let mut mock = MockTransport::default();
        startup(&mut mock);
        keyboard_leaves_for_host_1(&mut mock, [true, true, false]);
        let mut f = follower(mock, true, false);

        let events = f.poll(Duration::from_millis(20)).unwrap();

        assert_eq!(
            events,
            vec![
                Event::HostChange {
                    device: "MX Keys S".into(),
                    target: 1
                },
                Event::Followed {
                    moves: vec![FollowMove {
                        device: "MX Master 3S".into(),
                        from: 0,
                        to: 1
                    }],
                    dry_run: false
                },
            ]
        );
        assert_eq!(
            written(&f).last().unwrap(),
            &set_current_host(MOUSE, MOUSE_CH, 1)
        );
    }

    #[test]
    fn refuses_to_follow_to_unpaired_host() {
        let mut mock = MockTransport::default();
        startup(&mut mock);
        keyboard_leaves_for_host_1(&mut mock, [true, false, false]);
        let mut f = follower(mock, true, false);

        let events = f.poll(Duration::from_millis(20)).unwrap();

        assert_eq!(
            events[1],
            Event::Refused(SwitchError::NotPaired {
                device: "MX Master 3S".into(),
                channel: 2
            })
        );
        assert!(
            !written(&f).contains(&set_current_host(MOUSE, MOUSE_CH, 1)),
            "nothing must be switched"
        );
    }

    #[test]
    fn dry_run_reports_without_switching() {
        let mut mock = MockTransport::default();
        startup(&mut mock);
        keyboard_leaves_for_host_1(&mut mock, [true, true, false]);
        let mut f = follower(mock, true, true);

        let events = f.poll(Duration::from_millis(20)).unwrap();

        assert!(matches!(&events[1], Event::Followed { dry_run: true, moves } if moves.len() == 1));
        assert!(!written(&f).contains(&set_current_host(MOUSE, MOUSE_CH, 1)));
    }

    #[test]
    fn nothing_to_follow_when_other_device_is_offline() {
        let mut mock = MockTransport::default();
        startup(&mut mock);
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x0a, 0x00, 0x00, 0x01]));
        // Receiver error for the mouse request: ResourceError (device away).
        mock.reads
            .push_back(vec![0x10, MOUSE, 0x8f, MOUSE_CH, 0x0a, 0x09, 0x00]);
        let mut f = follower(mock, true, false);

        let events = f.poll(Duration::from_millis(20)).unwrap();

        assert_eq!(events[1], Event::NothingToFollow);
    }

    #[test]
    fn device_connecting_later_is_prepared_and_followed() {
        let mut mock = MockTransport::default();
        // Only the keyboard is online at start.
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x00, 0x0a, 0x0a]));
        // The mouse connects; the follower resolves its Change Host index.
        mock.reads
            .push_back(vec![0x10, MOUSE, 0x41, 0x10, 0x01, 0x34, 0xb0]);
        mock.reads
            .push_back(long(&[0x11, MOUSE, 0x00, 0x0a, MOUSE_CH]));
        // The mouse leaves for host 1; the keyboard is checked and moved.
        mock.reads
            .push_back(long(&[0x11, MOUSE, MOUSE_CH, 0x00, 0x00, 0x01]));
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x0a, 0x0a, 0x03, 0x00]));
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x0a, 0x0a, 0x03, 0x00]));
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x00, 0x0a, 0x0b]));
        push_hosts(
            &mut mock,
            KEYBOARD,
            0x0b,
            [true, true, false],
            [RECEIVER_A, RECEIVER_B, RECEIVER_A],
        );
        let mut f = follower(mock, false, false);

        let first = f.poll(Duration::from_millis(20)).unwrap();
        let second = f.poll(Duration::from_millis(20)).unwrap();

        assert_eq!(
            first,
            vec![Event::Connection {
                device: "MX Master 3S".into(),
                index: MOUSE,
                link_up: true
            }]
        );
        assert!(
            matches!(&second[1], Event::Followed { moves, .. } if moves[0].device == "MX Keys S")
        );
        assert_eq!(
            written(&f).last().unwrap(),
            &set_current_host(KEYBOARD, 0x0a, 1)
        );
    }

    /// A lookup asks the receiver to announce every device (every 10 s in
    /// the daemon): a device already known connected is not reported again.
    #[test]
    fn a_repeated_link_state_is_not_reported_again() {
        let mut mock = MockTransport::default();
        startup(&mut mock);
        let up = vec![0x10, MOUSE, 0x41, 0x10, 0x01, 0x34, 0xb0];
        let down = vec![0x10, MOUSE, 0x41, 0x10, 0x41, 0x34, 0xb0];
        for m in [up.clone(), down, up] {
            mock.reads.push_back(m);
        }
        let mut f = follower(mock, true, false);
        let mut seen = Vec::new();
        for _ in 0..3 {
            seen.extend(f.poll(Duration::from_millis(20)).unwrap());
        }
        let link = |link_up| Event::Connection {
            device: "MX Master 3S".into(),
            index: MOUSE,
            link_up,
        };
        assert_eq!(seen, vec![link(false), link(true)]);
    }

    #[test]
    fn watch_reports_events_until_the_receiver_fails() {
        let mut mock = MockTransport::default();
        startup(&mut mock);
        mock.reads
            .push_back(vec![0x10, MOUSE, 0x41, 0x10, 0x41, 0x34, 0xb0]);
        mock.fail_when_empty = true;
        let mut followers = [follower(mock, true, false)];
        let mut seen = Vec::new();

        let err = watch(&mut followers, Duration::from_millis(20), |i, e| {
            seen.push((i, e.clone()))
        });

        assert!(matches!(err, Error::Transport(_)), "got {err:?}");
        assert_eq!(
            seen,
            vec![(
                0,
                Event::Connection {
                    device: "MX Master 3S".into(),
                    index: MOUSE,
                    link_up: false
                }
            )]
        );
    }

    #[test]
    fn device_already_connected_before_watching_is_prepared_on_first_message() {
        let mut mock = MockTransport::default();
        // Discovery saw the mouse offline; its link-up came before the
        // receiver was opened, so the follower never saw it.
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x00, 0x0a, 0x0a]));
        // First mouse report: a battery event. The follower resolves Change
        // Host for the mouse.
        mock.reads
            .push_back(long(&[0x11, MOUSE, 0x08, 0x00, 0x5f, 0x08]));
        mock.reads
            .push_back(long(&[0x11, MOUSE, 0x00, 0x0a, MOUSE_CH]));
        // The mouse leaves for host 1; the keyboard follows.
        mock.reads
            .push_back(long(&[0x11, MOUSE, MOUSE_CH, 0x00, 0x00, 0x01]));
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x0a, 0x0a, 0x03, 0x00]));
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x0a, 0x0a, 0x03, 0x00]));
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x00, 0x0a, 0x0b]));
        push_hosts(
            &mut mock,
            KEYBOARD,
            0x0b,
            [true, true, false],
            [RECEIVER_A, RECEIVER_B, RECEIVER_A],
        );
        let mut f = follower(mock, false, false);

        assert!(f.poll(Duration::from_millis(20)).unwrap().is_empty());
        let events = f.poll(Duration::from_millis(20)).unwrap();

        assert!(
            matches!(events.get(1), Some(Event::Followed { moves, .. }) if moves[0].device == "MX Keys S"),
            "got {events:?}"
        );
    }

    #[test]
    fn watch_returns_at_once_without_followers() {
        let mut followers: [Follower<MockTransport>; 0] = [];
        let err = watch(&mut followers, Duration::from_millis(20), |_, _| {});
        assert!(matches!(err, Error::NothingToWatch), "got {err:?}");
    }

    #[test]
    fn failed_preparation_is_not_retried_on_every_message() {
        let mut mock = MockTransport::default();
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x00, 0x0a, 0x0a]));
        // Mouse battery event; its Change Host lookup fails.
        mock.reads
            .push_back(long(&[0x11, MOUSE, 0x08, 0x00, 0x5f, 0x08]));
        mock.reads
            .push_back(long(&[0x11, MOUSE, 0xff, 0x00, 0x0a, 0x05]));
        // Another mouse event right after: no new request.
        mock.reads
            .push_back(long(&[0x11, MOUSE, 0x08, 0x00, 0x5e, 0x08]));
        let mut f = follower(mock, false, false);

        f.poll(Duration::from_millis(20)).unwrap();
        let after_first = written(&f).len();
        f.poll(Duration::from_millis(20)).unwrap();

        assert_eq!(after_first, 2, "keyboard + one mouse lookup");
        assert_eq!(written(&f).len(), after_first, "lookup retried too soon");
    }

    #[test]
    fn ignores_untracked_devices_and_unrelated_events() {
        let mut mock = MockTransport::default();
        startup(&mut mock);
        // Battery event from the keyboard, then a report from slot 2.
        mock.reads
            .push_back(long(&[0x11, KEYBOARD, 0x08, 0x00, 0x64, 0x08]));
        mock.reads
            .push_back(long(&[0x11, 0x02, 0x0a, 0x00, 0x00, 0x01]));
        let mut f = follower(mock, true, false);

        assert!(f.poll(Duration::from_millis(20)).unwrap().is_empty());
        assert!(f.poll(Duration::from_millis(20)).unwrap().is_empty());
    }
}
