//! The long-lived link between the two daemons.
//!
//! Both daemons listen; the one whose public key sorts first also dials
//! when there is no link, so there is one connection. Each side pings every
//! second and counts the peer as present while a message arrived in the last
//! [`ALIVE`]. On top of that the daemons exchange their receivers (to find
//! the Easy-Switch channel that leads to the peer) and the pointer entries
//! (`Enter`, answered by `Entered` once the pointer is placed).

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::Error;
use crate::link::{Keypair, LinkReader, LinkWriter, Role, handshake, hex, unhex, with_deadline};
use crate::message::{CLIP_CHUNK, Message, Route, base64_decode, base64_encode, clip_limit};
use crate::peer::exchange_hello;

/// Time between pings.
pub const PING_EVERY: Duration = Duration::from_secs(1);
/// The peer counts as present while a message arrived within this time.
pub const ALIVE: Duration = Duration::from_secs(3);
/// How long `enter` waits for the peer to place the pointer.
pub const ENTER_TIMEOUT: Duration = Duration::from_millis(1000);
/// Time between connection attempts of the dialing side.
const DIAL_EVERY: Duration = Duration::from_secs(1);
/// Connections still in their handshake at the same time.
const MAX_HANDSHAKES: usize = 8;

/// Identity of a receiver, from the devices' host descriptors.
pub type ReceiverId = [u8; 6];

/// What one computer tells the other about its devices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Local {
    /// Receivers its connected devices use.
    pub receivers: Vec<ReceiverId>,
    /// Channel each connected device uses to reach it.
    pub routes: Vec<Route>,
}

impl Local {
    /// Adds what `found` reports to what was known: new receivers are
    /// added, and the routes reported for a device name replace those known
    /// for it (names compared ignoring case). Devices not reported keep their last
    /// route: a device asleep, off or on the other computer reports nothing,
    /// and forgetting it would leave Flow without its channel.
    pub fn merge(&mut self, found: Local) {
        for r in found.receivers {
            if !self.receivers.contains(&r) {
                self.receivers.push(r);
            }
        }
        // Grouped by name: two devices with the same name stay two routes,
        // so the edge still refuses to pick one of them by name.
        let mut found = found.routes;
        while let Some(first) = found.first() {
            let name = first.device.clone();
            let same = |r: &Route| r.device.eq_ignore_ascii_case(&name);
            let (group, rest): (Vec<Route>, Vec<Route>) = found.into_iter().partition(same);
            found = rest;
            let at = self.routes.iter().position(same);
            self.routes.retain(|r| !same(r));
            let at = at.unwrap_or(self.routes.len());
            self.routes.splice(at..at, group);
        }
    }
}

/// Settings of a session.
#[derive(Debug)]
pub struct SessionConfig {
    /// Port this daemon listens on, as told to the peer.
    pub listen_port: u16,
    /// Where the peer's daemon listens.
    pub peer_address: SocketAddr,
    /// Pinned public key of the peer.
    pub peer_key: Vec<u8>,
    pub keys: Keypair,
    /// Longest time a connection may take to authenticate.
    pub handshake_deadline: Duration,
}

/// What happened on the link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Connected {
        address: SocketAddr,
    },
    Disconnected {
        reason: String,
    },
    /// The peer sends the pointer here: place it at `position` (0..=10000)
    /// on the edge facing the peer, then call [`Session::entered`] with `id`.
    /// Skip it if `received` is older than [`ENTER_TIMEOUT`]: the peer has
    /// given up and will not switch.
    Enter {
        id: u32,
        position: u16,
        received: Instant,
    },
    /// The peer reported its receivers.
    PeerReceivers(Vec<ReceiverId>),
    /// The peer sent its clipboard (type checked against
    /// [`clip_limit`], size within it).
    Clipboard {
        mime: String,
        data: Vec<u8>,
    },
}

/// Clipboard content being received.
#[derive(Debug)]
struct Incoming {
    id: u32,
    mime: String,
    total: usize,
    data: Vec<u8>,
}

/// Adds one [`Message::Clip`] part. Returns the content once complete.
/// A part that does not continue the content being received drops it.
fn take_part(
    incoming: &mut Option<Incoming>,
    id: u32,
    mime: String,
    total: u32,
    offset: u32,
    data: &str,
) -> Result<Option<(String, Vec<u8>)>, String> {
    let result = add_part(incoming, id, mime, total, offset, data);
    if result.is_err() {
        *incoming = None;
    }
    result
}

fn add_part(
    incoming: &mut Option<Incoming>,
    id: u32,
    mime: String,
    total: u32,
    offset: u32,
    data: &str,
) -> Result<Option<(String, Vec<u8>)>, String> {
    let limit = clip_limit(&mime).ok_or_else(|| format!("clipboard type {mime} not accepted"))?;
    let total = total as usize;
    if total == 0 || total > limit {
        return Err(format!("clipboard size {total} not accepted"));
    }
    let bytes = base64_decode(data).ok_or("clipboard part is not base64")?;
    if bytes.is_empty() {
        return Err("empty clipboard part".into());
    }
    if offset == 0 {
        *incoming = Some(Incoming {
            id,
            mime: mime.clone(),
            total,
            data: Vec::with_capacity(total),
        });
    }
    let current = incoming
        .as_mut()
        .filter(|c| c.id == id && c.mime == mime && c.total == total)
        .filter(|c| c.data.len() == offset as usize)
        .ok_or("clipboard part does not continue the content")?;
    if current.data.len() + bytes.len() > total {
        return Err("clipboard part goes past the announced size".into());
    }
    current.data.extend_from_slice(&bytes);
    if current.data.len() < total {
        return Ok(None);
    }
    let done = incoming.take().expect("checked above");
    Ok(Some((done.mime, done.data)))
}

/// Handle to a running session; dropping it does not stop it, call
/// [`Session::stop`].
#[derive(Clone)]
pub struct Session {
    shared: Arc<Shared>,
}

struct Current {
    generation: u64,
    writer: LinkWriter,
}

struct Shared {
    config: SessionConfig,
    /// Taken by `stop` so the port is released at once.
    listener: Mutex<Option<TcpListener>>,
    events: Mutex<Sender<Event>>,
    current: Mutex<Option<Current>>,
    generation: AtomicU64,
    last_seen: Mutex<Instant>,
    own: Mutex<Local>,
    peer: Mutex<Local>,
    /// The `Enter` waiting for its answer: its id and who waits.
    entered: Mutex<Option<(u32, Sender<()>)>>,
    next_enter: AtomicU32,
    next_clip: AtomicU32,
    clip_send: Mutex<()>,
    handshakes: AtomicUsize,
    stopped: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn encode_receivers(list: &[ReceiverId]) -> Vec<String> {
    list.iter().map(|r| hex(r)).collect()
}

fn decode_receivers(list: &[String]) -> Vec<ReceiverId> {
    list.iter()
        .filter_map(|s| unhex(s)?.try_into().ok())
        .collect()
}

impl Session {
    /// Starts listening, dialing (when this side dials) and pinging.
    pub fn start(
        listener: TcpListener,
        config: SessionConfig,
        own: Local,
    ) -> Result<(Session, Receiver<Event>), Error> {
        listener.set_nonblocking(true)?;
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            config,
            listener: Mutex::new(Some(listener)),
            events: Mutex::new(tx),
            current: Mutex::new(None),
            generation: AtomicU64::new(0),
            last_seen: Mutex::new(Instant::now()),
            own: Mutex::new(own),
            peer: Mutex::new(Local::default()),
            entered: Mutex::new(None),
            next_enter: AtomicU32::new(1),
            next_clip: AtomicU32::new(1),
            clip_send: Mutex::new(()),
            handshakes: AtomicUsize::new(0),
            stopped: AtomicBool::new(false),
        });
        let s = Arc::clone(&shared);
        thread::spawn(move || accept_loop(&s));
        if shared.config.keys.public < shared.config.peer_key {
            let s = Arc::clone(&shared);
            thread::spawn(move || dial_loop(&s));
        }
        let s = Arc::clone(&shared);
        thread::spawn(move || ping_loop(&s));
        Ok((Session { shared }, rx))
    }

    /// True while the link is up and the peer answered recently.
    pub fn is_connected(&self) -> bool {
        lock(&self.shared.current).is_some() && lock(&self.shared.last_seen).elapsed() < ALIVE
    }

    /// Receivers the peer reported as its own.
    pub fn peer_receivers(&self) -> Vec<ReceiverId> {
        lock(&self.shared.peer).receivers.clone()
    }

    /// Channels the peer reported for its connected devices.
    pub fn peer_routes(&self) -> Vec<Route> {
        lock(&self.shared.peer).routes.clone()
    }

    /// What this computer reports.
    pub fn own(&self) -> Local {
        lock(&self.shared.own).clone()
    }

    /// What the peer reported, plus what was remembered about it.
    pub fn peer(&self) -> Local {
        lock(&self.shared.peer).clone()
    }

    /// Adds what was remembered about the peer (before a restart) for the
    /// devices it has not reported since: its reports are newer.
    pub fn remember_peer(&self, remembered: Local) {
        let mut known = lock(&self.shared.peer);
        let mut merged = remembered;
        merged.merge(std::mem::take(&mut *known));
        *known = merged;
    }

    /// Updates what this computer reports and tells the peer.
    pub fn set_own(&self, own: Local) {
        let message = Message::Receivers {
            receivers: encode_receivers(&own.receivers),
            routes: own.routes.clone(),
        };
        *lock(&self.shared.own) = own;
        let _ = self.shared.send(&message);
    }

    /// Asks the peer to place the pointer at `position` on its edge facing
    /// this computer, and waits until it did (or [`ENTER_TIMEOUT`]).
    pub fn enter(&self, position: u16) -> Result<(), Error> {
        if !self.is_connected() {
            return Err(Error::Protocol(
                "the other computer is not connected".into(),
            ));
        }
        let id = self.shared.next_enter.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        *lock(&self.shared.entered) = Some((id, tx));
        let answer = self
            .shared
            .send(&Message::Enter { id, position })
            .and_then(|()| {
                rx.recv_timeout(ENTER_TIMEOUT)
                    .map_err(|_| Error::Protocol("no answer".into()))
            });
        {
            let mut waiting = lock(&self.shared.entered);
            if waiting.as_ref().is_some_and(|(w, _)| *w == id) {
                *waiting = None;
            }
        }
        answer.map_err(|_| Error::Protocol("the other computer did not place the pointer".into()))
    }

    /// Tells the peer the pointer is placed (answer to the [`Event::Enter`]
    /// with this `id`).
    pub fn entered(&self, id: u32) -> Result<(), Error> {
        self.shared.send(&Message::Entered { id })
    }

    /// Sends clipboard content to the peer, in parts. Blocks until all
    /// parts are written (other messages go between the parts).
    pub fn send_clipboard(&self, mime: &str, data: &[u8]) -> Result<(), Error> {
        let limit = clip_limit(mime)
            .ok_or_else(|| Error::Protocol(format!("clipboard type {mime} not supported")))?;
        if data.is_empty() || data.len() > limit {
            return Err(Error::Protocol(format!(
                "clipboard content of {} bytes not sent (limit {limit})",
                data.len()
            )));
        }
        // One content at a time: the peer rebuilds one at a time, and parts
        // of two contents mixed would drop both.
        let _one_at_a_time = lock(&self.shared.clip_send);
        let id = self.shared.next_clip.fetch_add(1, Ordering::SeqCst);
        let total = u32::try_from(data.len()).expect("within the limit");
        for (i, part) in data.chunks(CLIP_CHUNK).enumerate() {
            self.shared.send(&Message::Clip {
                id,
                mime: mime.to_owned(),
                total,
                offset: u32::try_from(i * CLIP_CHUNK).expect("within the limit"),
                data: base64_encode(part),
            })?;
        }
        Ok(())
    }

    /// Stops all threads and closes the link.
    pub fn stop(&self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
        lock(&self.shared.listener).take();
        if let Some(c) = lock(&self.shared.current).take() {
            c.writer.close();
        }
    }
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    fn event(&self, event: Event) {
        let _ = lock(&self.events).send(event);
    }

    fn send(&self, message: &Message) -> Result<(), Error> {
        let writer = lock(&self.current)
            .as_ref()
            .map(|c| c.writer.clone())
            .ok_or_else(|| Error::Protocol("the other computer is not connected".into()))?;
        writer.send(message)
    }

    fn connected(&self) -> bool {
        lock(&self.current).is_some()
    }

    /// Authenticates `stream`, says hello and makes it the current link.
    fn establish(self: &Arc<Self>, stream: TcpStream, role: Role) -> Result<(), Error> {
        let cfg = &self.config;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(cfg.handshake_deadline))?;
        stream.set_write_timeout(Some(cfg.handshake_deadline))?;
        let guard = stream.try_clone()?;
        let own = lock(&self.own).clone();
        let (link, hello) = with_deadline(&guard, cfg.handshake_deadline, || {
            let mut link = handshake(stream, role, &cfg.keys, Some(&cfg.peer_key))?;
            let hello = exchange_hello(
                &mut link,
                cfg.listen_port,
                encode_receivers(&own.receivers),
                own.routes,
            )?;
            Ok((link, hello))
        })?;
        let address = link.stream().peer_addr()?;
        link.stream().set_read_timeout(Some(ALIVE))?;
        // A stuck write must not hold the link (and `stop`) for long.
        link.stream().set_write_timeout(Some(PING_EVERY))?;
        let (reader, writer) = link.split()?;
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        // Merged, not replaced: after the peer restarts, its devices away
        // from it keep the routes it reported before.
        let peer = {
            let mut known = lock(&self.peer);
            known.merge(Local {
                receivers: decode_receivers(&hello.receivers),
                routes: hello.routes,
            });
            known.receivers.clone()
        };
        *lock(&self.last_seen) = Instant::now();
        let old = lock(&self.current).replace(Current { generation, writer });
        if let Some(old) = old {
            old.writer.close();
        }
        if self.stopped() {
            self.drop_link(generation, "stopped".into());
            return Ok(());
        }
        self.event(Event::Connected { address });
        if !peer.is_empty() {
            self.event(Event::PeerReceivers(peer));
        }
        let s = Arc::clone(self);
        thread::spawn(move || read_loop(&s, reader, generation));
        Ok(())
    }

    /// Forgets the link of `generation` if it is still the current one.
    fn drop_link(&self, generation: u64, reason: String) {
        let mut current = lock(&self.current);
        if current.as_ref().is_some_and(|c| c.generation == generation) {
            if let Some(c) = current.take() {
                c.writer.close();
            }
            drop(current);
            self.event(Event::Disconnected { reason });
        }
    }
}

fn accept_loop(shared: &Arc<Shared>) {
    while !shared.stopped() {
        let accepted = match lock(&shared.listener).as_ref() {
            Some(l) => l.accept(),
            None => return,
        };
        match accepted {
            Ok((stream, from)) => {
                if shared.handshakes.fetch_add(1, Ordering::SeqCst) >= MAX_HANDSHAKES {
                    shared.handshakes.fetch_sub(1, Ordering::SeqCst);
                    tracing::debug!(%from, "too many pending connections, dropping one");
                    continue;
                }
                let s = Arc::clone(shared);
                thread::spawn(move || {
                    let _ = stream.set_nonblocking(false);
                    if let Err(e) = s.establish(stream, Role::Responder) {
                        tracing::debug!(%from, error = %e, "incoming connection refused");
                    }
                    s.handshakes.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot accept a connection");
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

fn dial_loop(shared: &Arc<Shared>) {
    while !shared.stopped() {
        if !shared.connected() {
            let cfg = &shared.config;
            let result = TcpStream::connect_timeout(&cfg.peer_address, cfg.handshake_deadline)
                .map_err(Error::from)
                .and_then(|stream| shared.establish(stream, Role::Initiator));
            if let Err(e) = result {
                tracing::debug!(error = %e, "cannot reach the other computer");
            }
        }
        thread::sleep(DIAL_EVERY);
    }
}

fn ping_loop(shared: &Arc<Shared>) {
    while !shared.stopped() {
        thread::sleep(PING_EVERY);
        if shared.connected() {
            let _ = shared.send(&Message::Ping);
        }
    }
}

fn read_loop(shared: &Arc<Shared>, mut reader: LinkReader, generation: u64) {
    // Clipboard parts belong to this connection: a new link starts over.
    let mut incoming = None;
    loop {
        let message = match reader.recv() {
            Ok(m) => m,
            Err(e) => {
                let reason = match &e {
                    Error::Io(io)
                        if matches!(
                            io.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        "the other computer stopped answering".to_owned()
                    }
                    other => other.to_string(),
                };
                shared.drop_link(generation, reason);
                return;
            }
        };
        *lock(&shared.last_seen) = Instant::now();
        match message {
            Message::Ping => {
                let _ = shared.send(&Message::Pong);
            }
            Message::Pong => {}
            Message::Enter { id, position } => shared.event(Event::Enter {
                id,
                position,
                received: Instant::now(),
            }),
            Message::Entered { id } => {
                let mut waiting = lock(&shared.entered);
                if waiting.as_ref().is_some_and(|(w, _)| *w == id) {
                    if let Some((_, tx)) = waiting.take() {
                        let _ = tx.send(());
                    }
                } else {
                    tracing::debug!(id, "ignoring a late answer to an entry");
                }
            }
            Message::Receivers { receivers, routes } => {
                let list = {
                    let mut known = lock(&shared.peer);
                    known.merge(Local {
                        receivers: decode_receivers(&receivers),
                        routes,
                    });
                    known.receivers.clone()
                };
                shared.event(Event::PeerReceivers(list));
            }
            Message::Clip {
                id,
                mime,
                total,
                offset,
                data,
            } => match take_part(&mut incoming, id, mime, total, offset, &data) {
                Ok(Some((mime, data))) => shared.event(Event::Clipboard { mime, data }),
                Ok(None) => {}
                Err(e) => tracing::debug!(error = %e, "flow: clipboard part dropped"),
            },
            other => tracing::debug!(?other, "ignoring message"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::generate_keypair;
    use crate::message::{CLIP_PNG, CLIP_TEXT};

    const A_RX: ReceiverId = [0x1b, 0xea, 0x03, 0x88, 0x54, 0xe8];
    const B_RX: ReceiverId = [0xb9, 0x4e, 0xe2, 0x97, 0x0c, 0xc3];

    struct Pair {
        a: (Session, Receiver<Event>),
        b: (Session, Receiver<Event>),
    }

    fn config(
        listener: &TcpListener,
        peer: SocketAddr,
        keys: Keypair,
        peer_key: Vec<u8>,
    ) -> SessionConfig {
        let listen_port = listener.local_addr().unwrap().port();
        SessionConfig {
            listen_port,
            peer_address: peer,
            peer_key,
            keys,
            handshake_deadline: Duration::from_millis(500),
        }
    }

    fn start(
        listener: TcpListener,
        peer: SocketAddr,
        keys: Keypair,
        peer_key: Vec<u8>,
        receivers: Vec<ReceiverId>,
    ) -> Result<(Session, Receiver<Event>), Error> {
        let c = config(&listener, peer, keys, peer_key);
        Session::start(
            listener,
            c,
            Local {
                receivers,
                routes: vec![],
            },
        )
    }

    fn start_pair(a_rx: Vec<ReceiverId>, b_rx: Vec<ReceiverId>) -> Pair {
        let (ka, kb) = (generate_keypair().unwrap(), generate_keypair().unwrap());
        let (la, lb) = (
            TcpListener::bind("127.0.0.1:0").unwrap(),
            TcpListener::bind("127.0.0.1:0").unwrap(),
        );
        let (aa, ab) = (la.local_addr().unwrap(), lb.local_addr().unwrap());
        let a = start(la, ab, ka.clone(), kb.public.clone(), a_rx).unwrap();
        let b = start(lb, aa, kb, ka.public, b_rx).unwrap();
        Pair { a, b }
    }

    /// Next event that is not `PeerReceivers`, within 5 s.
    fn next(rx: &Receiver<Event>) -> Event {
        loop {
            match rx.recv_timeout(Duration::from_secs(5)).expect("event") {
                Event::PeerReceivers(_) => continue,
                e => return e,
            }
        }
    }

    #[test]
    fn sessions_connect_and_exchange_receivers() {
        let p = start_pair(vec![A_RX], vec![B_RX]);
        assert!(matches!(next(&p.a.1), Event::Connected { .. }));
        assert!(matches!(next(&p.b.1), Event::Connected { .. }));
        assert!(p.a.0.is_connected() && p.b.0.is_connected());
        assert_eq!(p.a.0.peer_receivers(), vec![B_RX]);
        assert_eq!(p.b.0.peer_receivers(), vec![A_RX]);

        p.a.0.set_own(Local {
            receivers: vec![A_RX, [1; 6]],
            routes: vec![Route {
                device: "MX Keys S".into(),
                channel: 1,
            }],
        });
        let got = loop {
            match p.b.1.recv_timeout(Duration::from_secs(5)).unwrap() {
                Event::PeerReceivers(r) if r.len() == 2 => break r,
                _ => continue,
            }
        };
        assert_eq!(got, vec![A_RX, [1; 6]]);
        assert_eq!(
            p.b.0.peer_routes(),
            vec![Route {
                device: "MX Keys S".into(),
                channel: 1
            }]
        );
        p.a.0.stop();
        p.b.0.stop();
    }

    fn route(device: &str, channel: u8) -> Route {
        Route {
            device: device.into(),
            channel,
        }
    }

    #[test]
    fn merge_keeps_devices_not_reported_and_updates_the_others() {
        let mut known = Local {
            receivers: vec![A_RX],
            routes: vec![route("MX Keys S", 1), route("MX Master 3S For Mac", 1)],
        };
        // The mouse is on the other computer: only the keyboard is reported,
        // on another channel and spelled as its receiver does.
        known.merge(Local {
            receivers: vec![B_RX],
            routes: vec![route("MX KEYS S", 2)],
        });
        assert_eq!(known.receivers, vec![A_RX, B_RX]);
        assert_eq!(
            known.routes,
            vec![route("MX KEYS S", 2), route("MX Master 3S For Mac", 1)]
        );
    }

    /// Verifier probe: two devices with the same name stay two routes, so
    /// the edge still refuses to pick one by name.
    #[test]
    fn merge_keeps_same_name_devices_apart() {
        let mut known = Local {
            receivers: vec![],
            routes: vec![route("MX Master 3S", 2), route("MX Keys S", 1)],
        };
        known.merge(Local {
            receivers: vec![],
            routes: vec![route("MX Master 3S", 1), route("mx master 3s", 3)],
        });
        assert_eq!(
            known.routes,
            vec![
                route("MX Master 3S", 1),
                route("mx master 3s", 3),
                route("MX Keys S", 1)
            ]
        );
    }

    #[test]
    fn peer_routes_survive_a_report_without_the_device() {
        let p = start_pair(vec![A_RX], vec![B_RX]);
        next(&p.a.1);
        next(&p.b.1);
        let wait_routes = |n: usize, channel: u8| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                let r = p.b.0.peer_routes();
                if r.len() == n && r[0].channel == channel {
                    return r;
                }
                thread::sleep(Duration::from_millis(10));
            }
            p.b.0.peer_routes()
        };
        p.a.0.set_own(Local {
            receivers: vec![A_RX],
            routes: vec![route("MX Keys S", 1), route("MX Master 3S", 1)],
        });
        assert_eq!(wait_routes(2, 1).len(), 2);
        // Keyboard and mouse on different computers: A reports only the
        // keyboard, now through channel 3. B still knows the mouse's route.
        p.a.0.set_own(Local {
            receivers: vec![A_RX],
            routes: vec![route("MX Keys S", 3)],
        });
        assert_eq!(
            wait_routes(2, 3),
            vec![route("MX Keys S", 3), route("MX Master 3S", 1)]
        );
        p.a.0.stop();
        p.b.0.stop();
    }

    /// S8: what was remembered about the peer before a restart is used
    /// until the peer reports again; its newer reports win.
    #[test]
    fn remembered_peer_routes_fill_in_until_the_peer_reports() {
        let p = start_pair(vec![A_RX], vec![B_RX]);
        p.b.0.remember_peer(Local {
            receivers: vec![A_RX],
            routes: vec![route("MX Master 3S", 1), route("MX Keys S", 3)],
        });
        assert_eq!(p.b.0.peer().routes.len(), 2);
        next(&p.a.1);
        next(&p.b.1);
        let own = Local {
            receivers: vec![A_RX],
            routes: vec![route("MX Keys S", 1)],
        };
        p.a.0.set_own(own.clone());
        assert_eq!(p.a.0.own(), own);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && p.b.0.peer().routes.contains(&route("MX Keys S", 3)) {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            p.b.0.peer(),
            Local {
                receivers: vec![A_RX],
                routes: vec![route("MX Master 3S", 1), route("MX Keys S", 1)],
            }
        );
        p.a.0.stop();
        p.b.0.stop();
    }

    #[test]
    fn enter_waits_until_the_peer_placed_the_pointer() {
        let p = start_pair(vec![], vec![]);
        next(&p.a.1);
        next(&p.b.1);
        let b = p.b.0.clone();
        let placer = thread::spawn(move || {
            let e = next(&p.b.1);
            if let Event::Enter { id, .. } = e {
                b.entered(id).unwrap();
            }
            e
        });
        p.a.0.enter(5005).unwrap();
        assert!(matches!(
            placer.join().unwrap(),
            Event::Enter { position: 5005, .. }
        ));
        p.a.0.stop();
        p.b.0.stop();
    }

    #[test]
    fn enter_fails_without_an_answer_or_without_a_link() {
        let p = start_pair(vec![], vec![]);
        next(&p.a.1);
        next(&p.b.1);
        let start = Instant::now();
        assert!(p.a.0.enter(1).is_err());
        assert!(start.elapsed() >= ENTER_TIMEOUT);
        p.b.0.stop();
        assert!(matches!(next(&p.a.1), Event::Disconnected { .. }));
        assert!(!p.a.0.is_connected());
        let start = Instant::now();
        assert!(p.a.0.enter(1).is_err());
        assert!(start.elapsed() < Duration::from_millis(100));
        p.a.0.stop();
    }

    #[test]
    fn link_comes_back_after_the_peer_restarts() {
        let (ka, kb) = (generate_keypair().unwrap(), generate_keypair().unwrap());
        let (la, lb) = (
            TcpListener::bind("127.0.0.1:0").unwrap(),
            TcpListener::bind("127.0.0.1:0").unwrap(),
        );
        let (aa, ab) = (la.local_addr().unwrap(), lb.local_addr().unwrap());
        let (a, arx) = start(la, ab, ka.clone(), kb.public.clone(), vec![]).unwrap();
        let (b, brx) = start(lb, aa, kb.clone(), ka.public.clone(), vec![]).unwrap();
        next(&arx);
        next(&brx);
        b.stop();
        drop((b, brx));
        assert!(matches!(next(&arx), Event::Disconnected { .. }));
        // Restart the peer on the same port.
        thread::sleep(Duration::from_millis(100));
        let lb = TcpListener::bind(ab).unwrap();
        let (b, brx) = start(lb, aa, kb, ka.public, vec![]).unwrap();
        assert!(matches!(next(&arx), Event::Connected { .. }));
        assert!(matches!(next(&brx), Event::Connected { .. }));
        a.stop();
        b.stop();
    }

    #[test]
    fn strangers_and_slow_connections_do_not_block_the_peer() {
        let (ka, kb, stranger) = (
            generate_keypair().unwrap(),
            generate_keypair().unwrap(),
            generate_keypair().unwrap(),
        );
        // `b` only listens (its key sorts last), so `a` must dial.
        let (ka, kb) = if ka.public < kb.public {
            (ka, kb)
        } else {
            (kb, ka)
        };
        let lb = TcpListener::bind("127.0.0.1:0").unwrap();
        let ab = lb.local_addr().unwrap();
        let unused = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let (b, brx) = start(lb, unused, kb.clone(), ka.public.clone(), vec![]).unwrap();

        // A slow connection that never finishes its handshake.
        let mut slow = TcpStream::connect(ab).unwrap();
        use std::io::Write;
        slow.write_all(&[0x00, 0x20]).unwrap();
        // A stranger with another key.
        let s = TcpStream::connect(ab).unwrap();
        let _ = handshake(s, Role::Initiator, &stranger, Some(&kb.public));

        let la = TcpListener::bind("127.0.0.1:0").unwrap();
        let (a, arx) = start(la, ab, ka, kb.public, vec![]).unwrap();
        assert!(matches!(next(&arx), Event::Connected { .. }));
        assert!(matches!(next(&brx), Event::Connected { .. }));
        a.stop();
        b.stop();
    }

    /// Verifier probe (B2): an `Entered` that arrives after its `Enter`
    /// timed out must not approve the next one.
    #[test]
    fn a_late_entered_does_not_answer_the_next_enter() {
        let p = start_pair(vec![], vec![]);
        next(&p.a.1);
        next(&p.b.1);
        assert!(p.a.0.enter(1).is_err());
        let Event::Enter { id: first, .. } = next(&p.b.1) else {
            panic!("expected an entry");
        };
        let a = p.a.0.clone();
        let second = thread::spawn(move || a.enter(2));
        thread::sleep(Duration::from_millis(100));
        p.b.0.entered(first).unwrap(); // late answer to #1; #2 never placed
        assert!(
            second.join().unwrap().is_err(),
            "second enter satisfied by the late answer to the first"
        );
        p.a.0.stop();
        p.b.0.stop();
    }

    fn part(
        id: u32,
        mime: &str,
        total: u32,
        offset: u32,
        data: &[u8],
    ) -> (u32, String, u32, u32, String) {
        (id, mime.to_owned(), total, offset, base64_encode(data))
    }

    fn feed(
        inc: &mut Option<Incoming>,
        p: (u32, String, u32, u32, String),
    ) -> Result<Option<(String, Vec<u8>)>, String> {
        take_part(inc, p.0, p.1, p.2, p.3, &p.4)
    }

    #[test]
    fn parts_in_order_rebuild_the_content() {
        let mut inc = None;
        assert_eq!(feed(&mut inc, part(7, CLIP_TEXT, 5, 0, b"he")), Ok(None));
        assert_eq!(
            feed(&mut inc, part(7, CLIP_TEXT, 5, 2, b"llo")),
            Ok(Some((CLIP_TEXT.to_owned(), b"hello".to_vec())))
        );
        assert!(inc.is_none());
    }

    #[test]
    fn a_part_that_does_not_continue_drops_the_content() {
        // Gap.
        let mut inc = None;
        feed(&mut inc, part(1, CLIP_TEXT, 6, 0, b"ab")).unwrap();
        assert!(feed(&mut inc, part(1, CLIP_TEXT, 6, 4, b"ef")).is_err());
        assert!(inc.is_none());
        // Another id, without a start.
        feed(&mut inc, part(1, CLIP_TEXT, 6, 0, b"ab")).unwrap();
        assert!(feed(&mut inc, part(2, CLIP_TEXT, 6, 2, b"cd")).is_err());
        // More bytes than announced.
        feed(&mut inc, part(3, CLIP_TEXT, 3, 0, b"ab")).unwrap();
        assert!(feed(&mut inc, part(3, CLIP_TEXT, 3, 2, b"cd")).is_err());
        // A new start replaces an unfinished content.
        feed(&mut inc, part(4, CLIP_TEXT, 4, 0, b"ab")).unwrap();
        assert_eq!(
            feed(&mut inc, part(5, CLIP_TEXT, 1, 0, b"z")),
            Ok(Some((CLIP_TEXT.to_owned(), b"z".to_vec())))
        );
    }

    #[test]
    fn unknown_types_oversized_empty_or_bad_parts_are_refused() {
        let mut inc = None;
        assert!(feed(&mut inc, part(1, "text/html", 1, 0, b"x")).is_err());
        assert!(feed(&mut inc, part(1, CLIP_TEXT, (1 << 20) + 1, 0, b"x")).is_err());
        assert!(feed(&mut inc, part(1, CLIP_TEXT, 0, 0, b"")).is_err());
        assert!(take_part(&mut inc, 1, CLIP_TEXT.into(), 4, 0, "!!!!").is_err());
        assert!(inc.is_none());
    }

    #[test]
    fn clipboard_reaches_the_peer_in_parts() {
        let p = start_pair(vec![], vec![]);
        next(&p.a.1);
        next(&p.b.1);
        let image: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        p.a.0.send_clipboard(CLIP_PNG, &image).unwrap();
        assert_eq!(
            next(&p.b.1),
            Event::Clipboard {
                mime: CLIP_PNG.into(),
                data: image
            }
        );
        assert!(p.a.0.send_clipboard("text/html", b"x").is_err());
        assert!(
            p.a.0
                .send_clipboard(CLIP_TEXT, &vec![b'x'; (1 << 20) + 1])
                .is_err()
        );
        assert!(p.a.0.send_clipboard(CLIP_TEXT, b"").is_err());
        // Still connected and usable after the refusals.
        p.a.0.send_clipboard(CLIP_TEXT, b"hola").unwrap();
        assert_eq!(
            next(&p.b.1),
            Event::Clipboard {
                mime: CLIP_TEXT.into(),
                data: b"hola".to_vec()
            }
        );
        p.a.0.stop();
        p.b.0.stop();
    }

    /// Review R3/R4: two sends at once must not mix their parts.
    #[test]
    fn overlapping_clipboard_sends_both_arrive_whole() {
        let p = start_pair(vec![], vec![]);
        next(&p.a.1);
        next(&p.b.1);
        let first = vec![1u8; 150_000];
        let second = vec![2u8; 150_000];
        let (a1, a2) = (p.a.0.clone(), p.a.0.clone());
        let (f, s) = (first.clone(), second.clone());
        let t1 = thread::spawn(move || a1.send_clipboard(CLIP_PNG, &f));
        let t2 = thread::spawn(move || a2.send_clipboard(CLIP_PNG, &s));
        t1.join().unwrap().unwrap();
        t2.join().unwrap().unwrap();
        let mut got = vec![next(&p.b.1), next(&p.b.1)];
        got.sort_by_key(|e| match e {
            Event::Clipboard { data, .. } => data[0],
            _ => 0,
        });
        assert_eq!(
            got,
            vec![
                Event::Clipboard {
                    mime: CLIP_PNG.into(),
                    data: first
                },
                Event::Clipboard {
                    mime: CLIP_PNG.into(),
                    data: second
                },
            ]
        );
        p.a.0.stop();
        p.b.0.stop();
    }
}
