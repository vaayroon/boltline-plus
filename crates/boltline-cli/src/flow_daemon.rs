//! Flow inside `boltline daemon`: when the pointer reaches the outer edge
//! facing the paired computer, the peer places its pointer and keyboard and
//! mouse move there with Change Host (see `docs/flow.md`).

use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use desktop::edge::{self, Edge};
use desktop::{Pointer, Screen};
use flow::config::{Config, Side, config_dir, load_or_create_identity};
use flow::link::unhex;
use flow::message::Route;
use flow::peer;
use flow::session::{Event, Local, Session, SessionConfig};
use flow::state::Remembered;
use hidpp::discovery::DeviceEntry;
use hidpp::switch::{current_receiver, plan_to_peer};
use hidpp::transport::hidapi::HidBackend;

use crate::{
    Lookup, Notice, SwitchTarget, apply_moves, candidates, lookup_targets, reread_targets,
};

/// How often the pointer position is read.
const POLL: Duration = Duration::from_millis(15);
/// How often the screen layout is read again.
const SCREENS_EVERY: Duration = Duration::from_secs(2);
/// How often this computer's receivers are looked up.
const RECEIVERS_EVERY: Duration = Duration::from_secs(10);
/// Wait before looking for the desktop again.
const DESKTOP_RETRY: Duration = Duration::from_secs(5);
/// Pixels inside the edge where an entering pointer is placed.
const INSET: i32 = 40;
/// The edge is armed again once the pointer is this far from it.
const REARM: i32 = 80;

fn edge_of(side: Side) -> Edge {
    match side {
        Side::Left => Edge::Left,
        Side::Right => Edge::Right,
        Side::Top => Edge::Top,
        Side::Bottom => Edge::Bottom,
    }
}

/// A device's own Easy-Switch key moved it to channel `target` (0-based),
/// as the Easy-Switch follower saw it.
pub struct KeySwitch {
    pub device: String,
    pub target: u8,
    pub at: Instant,
}

/// Older key switches are dropped (Flow was not running yet, for example).
const KEY_SWITCH_FRESH: Duration = Duration::from_secs(2);

/// Whether channel `target` (0-based) of `device` leads to the paired
/// computer: the channel the peer reported for that device (names compared
/// ignoring case: receivers and devices spell them differently), or, when no
/// name matches, the channel every reported route uses.
fn leads_to_peer(device: &str, target: u8, routes: &[Route]) -> bool {
    let channel = target.saturating_add(1);
    if let Some(r) = routes
        .iter()
        .find(|r| r.device.eq_ignore_ascii_case(device))
    {
        return r.channel == channel;
    }
    !routes.is_empty() && routes.iter().all(|r| r.channel == channel)
}

/// Sends the clipboard when a device's Easy-Switch key moved it to the
/// paired computer, as a hand-over at the edge does.
fn key_switches(session: &Session, switches: &Receiver<KeySwitch>, clip: &ClipCtx) {
    while let Ok(s) = switches.try_recv() {
        if s.at.elapsed() > KEY_SWITCH_FRESH || !session.is_connected() {
            continue;
        }
        if !leads_to_peer(&s.device, s.target, &session.peer_routes()) {
            tracing::debug!(
                device = s.device,
                target = s.target,
                "flow: key switch elsewhere"
            );
            continue;
        }
        if clip.dry_run {
            println!(
                "Flow: clipboard would be sent ({} switched with its key) [dry run].",
                s.device
            );
            continue;
        }
        #[cfg(unix)]
        crate::flow_clip::send_in_background(session.clone(), clip.synced.clone());
    }
}

/// Wait before trying to start Flow again after a problem.
const START_RETRY: Duration = Duration::from_secs(10);

/// Starts Flow in a background thread when a computer is paired. Problems
/// (port in use, address not resolving) are printed once and retried; they
/// never stop the Easy-Switch part of the daemon.
///
/// Returns where the Easy-Switch follower reports what it sees.
pub fn start(dry_run: bool) -> FlowLink {
    let (tx, switches) = std::sync::mpsc::channel();
    let presence = Presence::default();
    let link = FlowLink {
        key_switches: tx,
        presence: presence.clone(),
    };
    std::thread::spawn(move || {
        let mut problem = Notice::default();
        loop {
            match prepare() {
                Ok(Some(p)) => {
                    let devices = Devices::new(p.known.clone(), presence);
                    return run(p, &switches, devices, dry_run);
                }
                Ok(None) => return,
                Err(e) => {
                    if let Some(m) = problem.update(format!("{e:#}")) {
                        println!("Flow: not started: {m}. Retrying.");
                    }
                }
            }
            std::thread::sleep(START_RETRY);
        }
    });
    link
}

/// Where the Easy-Switch follower tells Flow what it sees.
pub struct FlowLink {
    /// Devices moved by their own Easy-Switch key.
    pub key_switches: std::sync::mpsc::Sender<KeySwitch>,
    /// Devices connecting and leaving.
    pub presence: Presence,
}

/// This computer's devices, as Flow knows them.
#[derive(Clone)]
struct Devices {
    known: Known,
    presence: Presence,
    /// Set once the first lookup was taken in.
    looked_up: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

/// A crossing that reads devices longer than this says so.
const SLOW_CROSSING: Duration = Duration::from_secs(1);

/// How long a crossing waits for the first lookup after the start.
const FIRST_LOOKUP_WAIT: Duration = Duration::from_secs(15);

impl Devices {
    fn new(known: Known, presence: Presence) -> Self {
        Self {
            known,
            presence,
            looked_up: Arc::default(),
        }
    }

    /// Waits up to `timeout` for the first lookup; true once it was taken in.
    fn wait_first_lookup(&self, timeout: Duration) -> bool {
        let (done, changed) = &*self.looked_up;
        let guard = done.lock().expect("first lookup lock");
        let (guard, _) = changed
            .wait_timeout_while(guard, timeout, |done| !*done)
            .expect("first lookup lock");
        *guard
    }

    /// Takes in what a lookup started at `at` found (see [`update_known`]).
    /// A device away during the lookup stays known and is read at the edge
    /// once it connects.
    fn take(&self, lookup: &Lookup, at: Instant) {
        record_lookup(&self.presence, lookup, at);
        update_known(
            &mut self.known.lock().expect("known devices lock"),
            entries(&lookup.targets),
            lookup.away.clone(),
            address_key,
        );
        self.first_lookup_over();
    }

    /// The first lookup is over, taken in or failed: crossings stop waiting.
    fn first_lookup_over(&self) {
        let (done, changed) = &*self.looked_up;
        *done.lock().expect("first lookup lock") = true;
        changed.notify_all();
    }
}

/// A started Flow session and what it starts from.
struct Prepared {
    session: Session,
    events: Receiver<Event>,
    edge: Edge,
    /// What this computer reports first.
    own: Local,
    known: Known,
    state: StateFile,
}

/// Devices of this computer's receivers: those with Easy-Switch seen by a
/// lookup, and those away during it (they may have it). The ones connected
/// now are read again at the edge instead of looking for devices, which
/// takes seconds.
type Known = Arc<Mutex<Vec<DeviceEntry>>>;

/// Whether each receiver slot is connected to this computer: what the
/// Easy-Switch watcher saw last (`connected` / `disconnected`), or a lookup
/// when it is newer.
#[derive(Clone, Default)]
pub struct Presence(Arc<Mutex<Slots>>);

/// Per receiver slot: connected or not, and since when that is known.
type Slots = HashMap<(String, u8), (bool, Instant)>;

impl Presence {
    /// The watcher saw slot `index` of receiver `path` connect or leave.
    pub fn set(&self, path: &str, index: u8, online: bool) {
        self.lock()
            .insert(slot_key(path, index), (online, Instant::now()));
    }

    /// A lookup started at `at` found the slot connected or not. Ignored if
    /// the watcher saw a change since: the lookup may have read it before.
    fn seen(&self, path: &str, index: u8, online: bool, at: Instant) {
        let mut map = self.lock();
        let slot = map.entry(slot_key(path, index)).or_insert((online, at));
        if slot.1 <= at {
            *slot = (online, at);
        }
    }

    fn is_online(&self, path: &str, index: u8) -> Option<bool> {
        self.lock().get(&slot_key(path, index)).map(|s| s.0)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Slots> {
        self.0.lock().expect("presence lock")
    }
}

/// The known devices to read at the edge: those connected now, and those
/// nobody has seen yet (read to find out). Devices away are skipped: reading
/// them only waits for a timeout.
fn connected<T: Clone>(
    known: &[T],
    presence: &Presence,
    key: impl Fn(&T) -> (String, u8),
) -> Vec<T> {
    known
        .iter()
        .filter(|k| {
            let (path, index) = key(k);
            presence.is_online(&path, index) != Some(false)
        })
        .cloned()
        .collect()
}

/// Records in `presence` what a lookup started at `at` found.
fn record_lookup(presence: &Presence, lookup: &Lookup, at: Instant) {
    let online = lookup.targets.iter().map(|t| (&t.entry, true));
    let away = lookup.away.iter().map(|e| (e, false));
    for (e, on) in online.chain(away) {
        presence.seen(&e.address.interface.path(), e.address.index, on, at);
    }
}

/// Takes in what a lookup found: devices `online` (read, with their own
/// names) replace what was known about them; devices `away` are added only
/// if unknown, so they keep the name read from them (the receiver's is
/// shortened, `MX Master 3S M`, and would not match the peer's route).
/// Devices of a receiver the lookup did not see at all are dropped: it was
/// unplugged or came back under another path, and reading them at the edge
/// would only fail.
fn update_known<T>(
    known: &mut Vec<T>,
    online: Vec<T>,
    away: Vec<T>,
    key: impl Fn(&T) -> (String, u8),
) {
    let paths: Vec<String> = online.iter().chain(&away).map(|d| key(d).0).collect();
    known.retain(|k| paths.contains(&key(k).0));
    merge(known, online, &key);
    for d in away {
        if !known.iter().any(|k| key(k) == key(&d)) {
            known.push(d);
        }
    }
}

fn prepare() -> anyhow::Result<Option<Prepared>> {
    let dir = config_dir()?;
    let config = Config::load(&dir)?;
    let Some(peer_cfg) = config.peer else {
        tracing::debug!("flow: no paired computer");
        return Ok(None);
    };
    let Some(side) = peer_cfg.side else {
        println!(
            "Flow: not started: set where the other computer is with `boltline flow side <left|right|top|bottom>`."
        );
        return Ok(None);
    };
    let peer_key = unhex(&peer_cfg.key).context("invalid peer key in flow.toml")?;
    let keys = load_or_create_identity(&dir)?;
    let peer_address = peer::resolve(&peer_cfg.address, config.port)?;
    let listener = std::net::TcpListener::bind(("0.0.0.0", config.port))
        .with_context(|| format!("cannot listen on port {}", config.port))?;
    // Starts from what was remembered (S8), not from a device lookup: a
    // lookup waits for every device that is off or away to time out (17 s
    // seen with the mouse off and the keyboard on the other computer), and
    // the edge would not switch meanwhile. The first lookup runs at once in
    // the background (`refresh_loop`).
    let (state, remembered) = StateFile::open(dir.clone());
    let own = remembered.own;
    let known = Known::default();
    let (session, events) = Session::start(
        listener,
        SessionConfig {
            listen_port: config.port,
            peer_address,
            peer_key,
            keys,
            handshake_deadline: peer::TIMEOUT,
        },
        own.clone(),
    )?;
    session.remember_peer(remembered.peer);
    println!(
        "Flow: paired computer {} on the {} side.",
        peer_cfg.address,
        format!("{side:?}").to_lowercase()
    );
    Ok(Some(Prepared {
        session,
        events,
        edge: edge_of(side),
        own,
        known,
        state,
    }))
}

/// Receivers this computer's connected devices use now, and the channel
/// each of them uses to reach this computer.
fn local_info(targets: &[SwitchTarget]) -> Local {
    let mut out = Local::default();
    for c in candidates(targets) {
        if let Some(r) = current_receiver(&c) {
            if !out.receivers.contains(&r) {
                out.receivers.push(r);
            }
        }
        out.routes.push(Route {
            device: c.name.to_owned(),
            channel: c.host.current + 1,
        });
    }
    out
}

/// Adds the items of `found` missing from `known` (by `key`) and refreshes
/// the others.
fn merge<T, K: PartialEq>(known: &mut Vec<T>, found: Vec<T>, key: impl Fn(&T) -> K) {
    for item in found {
        match known.iter_mut().find(|k| key(k) == key(&item)) {
            Some(slot) => *slot = item,
            None => known.push(item),
        }
    }
}

/// A device is its receiver interface and slot. Not its name: a name read
/// wrong once (or the receiver's spelling while the device was away) would
/// leave a second entry for the same device, read again at every edge.
fn address_key(e: &DeviceEntry) -> (String, u8) {
    slot_key(&e.address.interface.path(), e.address.index)
}

fn slot_key(path: &str, index: u8) -> (String, u8) {
    (path.to_owned(), index)
}

fn entries(targets: &[SwitchTarget]) -> Vec<DeviceEntry> {
    targets.iter().map(|t| t.entry.clone()).collect()
}

#[cfg(unix)]
fn open_desktop() -> Result<Box<dyn Pointer + Send>, desktop::Error> {
    let mut q = desktop::qtile::Qtile::from_env()?;
    q.screens()?;
    Ok(Box::new(q))
}

#[cfg(not(unix))]
fn open_desktop() -> Result<Box<dyn Pointer + Send>, desktop::Error> {
    Err(desktop::Error::NotFound(
        "no desktop backend for this operating system yet".into(),
    ))
}

struct State {
    edge: Edge,
    dry_run: bool,
    screens: Vec<Screen>,
    screens_at: Instant,
    devices: Devices,
    /// False right after a switch or an entry, until the pointer moves away
    /// from the edge: one crossing gives one switch.
    armed: bool,
}

fn run(p: Prepared, switches: &Receiver<KeySwitch>, devices: Devices, dry_run: bool) {
    let Prepared {
        session,
        events,
        edge,
        own,
        state,
        ..
    } = p;
    let (session, events) = (&session, &events);
    // Looking devices up takes seconds (HID timeouts on devices that are
    // away): never on the thread that watches the pointer and answers
    // entries, or the answers come too late.
    let s = session.clone();
    let d = devices.clone();
    std::thread::spawn(move || refresh_loop(&s, own, &d, &state));
    // Survives a lost desktop, and applies without one.
    let clip = ClipCtx::new(dry_run);
    let mut desktop_problem = Notice::default();
    loop {
        let mut pointer = match open_desktop() {
            Ok(p) => p,
            Err(e) => {
                if let Some(m) = desktop_problem.update(e.to_string()) {
                    println!("Flow: waiting for the desktop ({m}).");
                }
                drain(session, events, None, &mut None, &clip);
                key_switches(session, switches, &clip);
                std::thread::sleep(DESKTOP_RETRY);
                continue;
            }
        };
        desktop_problem.clear();
        println!(
            "Flow: watching the pointer ({}){}.",
            pointer.name().unwrap_or_else(|_| "?".into()),
            if dry_run { " [dry run]" } else { "" }
        );
        let mut state = Some(State {
            edge,
            dry_run,
            screens: Vec::new(),
            screens_at: Instant::now() - SCREENS_EVERY,
            devices: devices.clone(),
            armed: true,
        });
        loop {
            if let Err(e) = step(session, events, pointer.as_mut(), &mut state, &clip)
                .map(|()| key_switches(session, switches, &clip))
            {
                println!("Flow: desktop lost ({e}); looking for it again.");
                break;
            }
            std::thread::sleep(POLL);
        }
    }
}

/// Looks up this computer's receivers and routes again from time to time
/// and tells the peer when they changed. Devices away (on the other
/// computer, asleep or off) report nothing: their last route is kept.
fn refresh_loop(session: &Session, mut own: Local, devices: &Devices, state: &StateFile) {
    loop {
        refresh(session, &mut own, devices);
        devices.first_lookup_over();
        // What the peer reported since is kept too.
        state.save_if_changed(session);
        std::thread::sleep(RECEIVERS_EVERY);
    }
}

/// One lookup of this computer's devices; tells the peer when what this
/// computer reports changed.
fn refresh(session: &Session, own: &mut Local, devices: &Devices) {
    let Ok(backend) = HidBackend::new() else {
        return;
    };
    let at = Instant::now();
    let Ok(lookup) = lookup_targets(&backend) else {
        return;
    };
    devices.take(&lookup, at);
    // Devices away keep their last route (see `Local::merge`).
    let mut merged = own.clone();
    merged.merge(local_info(&lookup.targets));
    if merged != *own {
        *own = merged.clone();
        session.set_own(merged);
    }
}

/// The routes Flow learned, kept in the configuration directory so a
/// restart or a reboot does not forget them (see `flow::state`).
struct StateFile {
    dir: std::path::PathBuf,
    saved: Mutex<Remembered>,
}

impl StateFile {
    /// Reads what was remembered in `dir`; a damaged file is reported and
    /// remembers nothing.
    fn open(dir: std::path::PathBuf) -> (Self, Remembered) {
        let remembered = Remembered::load(&dir).unwrap_or_else(|e| {
            println!("Flow: starting without the remembered routes ({e}).");
            Remembered::default()
        });
        let file = Self {
            dir,
            saved: Mutex::new(remembered.clone()),
        };
        (file, remembered)
    }

    fn save_if_changed(&self, session: &Session) {
        let now = Remembered {
            own: session.own(),
            peer: session.peer(),
        };
        let mut saved = self.saved.lock().expect("state file lock");
        if *saved == now {
            return;
        }
        match now.save(&self.dir) {
            Ok(()) => *saved = now,
            Err(e) => tracing::warn!(error = %e, "flow: cannot save the routes"),
        }
    }
}

/// Handles link events; with a desktop, also places the entering pointer.
fn drain(
    session: &Session,
    events: &Receiver<Event>,
    mut pointer: Option<&mut dyn Pointer>,
    state: &mut Option<State>,
    clip: &ClipCtx,
) {
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Connected { address } => println!("Flow: connected to {address}."),
            Event::Disconnected { reason } => println!("Flow: disconnected ({reason})."),
            Event::PeerReceivers(list) => tracing::debug!(?list, "flow: peer receivers"),
            Event::Clipboard { mime, data } => {
                received_clipboard(clip, mime, data);
            }
            Event::Enter {
                id,
                position,
                received,
            } => {
                // Half the sender's wait: the sender started counting before
                // sending, so an entry this old may already be given up.
                if received.elapsed() >= flow::session::ENTER_TIMEOUT / 2 {
                    println!("Flow: ignoring a late entry (the other computer gave up).");
                    continue;
                }
                let (Some(p), Some(st)) = (pointer.as_deref_mut(), state.as_mut()) else {
                    tracing::debug!("flow: entry ignored, no desktop");
                    continue;
                };
                let Some((x, y)) = edge::entry_point(&st.screens, st.edge, position, INSET) else {
                    println!("Flow: no screens to place the pointer on.");
                    continue;
                };
                if st.dry_run {
                    // No answer either: the other computer must not switch
                    // towards a computer that only pretends.
                    println!("Flow: pointer would come in at ({x}, {y}) [dry run].");
                    continue;
                }
                match p.warp(x, y) {
                    Ok(()) => {
                        st.armed = false;
                        let _ = session.entered(id);
                        println!("Flow: pointer comes in at ({x}, {y}).");
                    }
                    Err(e) => println!("Flow: cannot place the pointer: {e}"),
                }
            }
        }
    }
}

fn step(
    session: &Session,
    events: &Receiver<Event>,
    pointer: &mut dyn Pointer,
    state: &mut Option<State>,
    clip: &ClipCtx,
) -> Result<(), desktop::Error> {
    {
        let st = state.as_mut().expect("state is set while watching");
        if st.screens_at.elapsed() >= SCREENS_EVERY {
            st.screens = pointer.screens()?;
            st.screens_at = Instant::now();
        }
    }
    drain(session, events, Some(&mut *pointer), state, clip);
    let st = state.as_mut().expect("state is set while watching");
    let at = pointer.position()?;
    if !st.armed {
        if edge::distance(&st.screens, st.edge, at).is_some_and(|d| d >= REARM) {
            st.armed = true;
        }
        return Ok(());
    }
    let Some(position) = edge::crossing(&st.screens, st.edge, at) else {
        return Ok(());
    };
    st.armed = false;
    if let Err(e) = cross(session, st, position) {
        // Printed on every crossing: the edge is armed again only after
        // the pointer moved away, so this cannot flood the log.
        println!("Flow: not switching: {e:#}");
        return Ok(());
    }
    // Keep this computer's pointer off the edge while the devices are away.
    if let Some((x, y)) = edge::entry_point(&st.screens, st.edge, position, INSET) {
        if !st.dry_run {
            pointer.warp(x, y)?;
        }
    }
    if !st.dry_run {
        // The clipboard goes with the pointer.
        #[cfg(unix)]
        crate::flow_clip::send_in_background(session.clone(), clip.synced.clone());
    }
    Ok(())
}

/// Clipboard settings of the daemon, kept while the desktop is away.
#[derive(Clone, Default)]
struct ClipCtx {
    dry_run: bool,
    /// What both computers have in their clipboard.
    #[cfg(unix)]
    synced: crate::flow_clip::Synced,
}

impl ClipCtx {
    fn new(dry_run: bool) -> Self {
        Self {
            dry_run,
            #[cfg(unix)]
            synced: crate::flow_clip::Synced::default(),
        }
    }
}

/// Clipboard content from the peer: written here, except in a dry run (also
/// while there is no desktop). Returns whether a write was started.
fn received_clipboard(clip: &ClipCtx, mime: String, data: Vec<u8>) -> bool {
    #[cfg(unix)]
    {
        if clip.dry_run {
            println!("{}", crate::flow_clip::dry_run_note(&mime, data.len()));
            return false;
        }
        crate::flow_clip::write_in_background(clip.synced.clone(), mime, data);
        true
    }
    #[cfg(not(unix))]
    {
        let _ = clip;
        tracing::debug!(mime, len = data.len(), "flow: no clipboard backend here");
        false
    }
}

/// The pointer reached the edge: check everything, then hand over.
fn cross(session: &Session, st: &State, position: u16) -> anyhow::Result<()> {
    if !session.is_connected() {
        anyhow::bail!("the other computer is not connected");
    }
    let started = Instant::now();
    // Right after the start: the first lookup is running and a full lookup
    // here would only wait for it, then do it all again.
    st.devices.wait_first_lookup(FIRST_LOOKUP_WAIT);
    let waited = started.elapsed();
    let backend = HidBackend::new()?;
    let known = st.devices.known.lock().expect("known devices lock").clone();
    // Fast path: read the channels of the devices connected here now. If
    // one of them does not answer, fall back to a full lookup.
    let now = connected(&known, &st.devices.presence, address_key);
    let mut full = false;
    let targets = match reread_targets(&backend, &now) {
        Ok(t) if !t.is_empty() => t,
        quick => {
            full = true;
            if let Err(e) = quick {
                tracing::debug!(error = %e, "flow: known devices not readable, full lookup");
            }
            let at = Instant::now();
            let lookup = lookup_targets(&backend)?;
            st.devices.take(&lookup, at);
            if !lookup.unreadable.is_empty() {
                // All devices or none: a device that cannot be read now
                // could be left behind.
                anyhow::bail!("cannot read {} right now", lookup.unreadable.join(", "));
            }
            lookup.targets
        }
    };
    let elapsed = started.elapsed();
    if elapsed >= SLOW_CROSSING {
        // Said, so a slow hand-over can be told apart in the log.
        println!(
            "Flow: devices read in {:.1} s ({}{}).",
            elapsed.as_secs_f32(),
            if full {
                "full lookup"
            } else {
                "connected devices"
            },
            if waited >= SLOW_CROSSING {
                format!(
                    ", {:.1} s waiting for the first lookup",
                    waited.as_secs_f32()
                )
            } else {
                String::new()
            }
        );
    } else {
        tracing::debug!(?elapsed, "flow: devices read");
    }
    let candidates = candidates(&targets);
    let routes: Vec<(String, u8)> = session
        .peer_routes()
        .into_iter()
        .map(|r| (r.device, r.channel))
        .collect();
    let moves = plan_to_peer(&candidates, &session.peer_receivers(), &routes)?;
    if moves.is_empty() {
        anyhow::bail!("no device to move");
    }
    if st.dry_run {
        for m in &moves {
            println!(
                "Flow: {} would switch, channel {} -> {} [dry run]",
                m.name,
                m.from + 1,
                m.to + 1
            );
        }
        return Ok(());
    }
    session
        .enter(position)
        .context("the other computer did not take the pointer")?;
    apply_moves(&backend, &targets, &moves).context(
        "a device could not switch; the devices switched before it are already on the \
         other computer: use their Easy-Switch key to bring them back",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        warps: Vec<(i32, i32)>,
    }

    impl Pointer for Fake {
        fn name(&mut self) -> Result<String, desktop::Error> {
            Ok("fake".into())
        }
        fn position(&mut self) -> Result<(i32, i32), desktop::Error> {
            Ok((500, 500))
        }
        fn screens(&mut self) -> Result<Vec<Screen>, desktop::Error> {
            Ok(vec![Screen {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            }])
        }
        fn warp(&mut self, x: i32, y: i32) -> Result<(), desktop::Error> {
            self.warps.push((x, y));
            Ok(())
        }
    }

    fn idle_session() -> Session {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let unused = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        Session::start(
            l,
            SessionConfig {
                listen_port: 1,
                peer_address: unused,
                peer_key: vec![0xff; 32],
                keys: flow::link::generate_keypair().unwrap(),
                handshake_deadline: Duration::from_millis(200),
            },
            Local::default(),
        )
        .unwrap()
        .0
    }

    fn entry(dry_run: bool, age: Duration) -> Vec<(i32, i32)> {
        let session = idle_session();
        let (tx, events) = std::sync::mpsc::channel();
        tx.send(Event::Enter {
            id: 1,
            position: 5000,
            received: Instant::now() - age,
        })
        .unwrap();
        let mut fake = Fake { warps: vec![] };
        let mut state = Some(State {
            edge: Edge::Left,
            dry_run,
            screens: fake.screens().unwrap(),
            screens_at: Instant::now(),
            devices: Devices::new(Known::default(), Presence::default()),
            armed: true,
        });
        drain(
            &session,
            &events,
            Some(&mut fake),
            &mut state,
            &ClipCtx::default(),
        );
        session.stop();
        fake.warps
    }

    #[test]
    fn background_lookups_add_devices_and_never_drop_them() {
        let mut known = vec![("kbd", 1), ("mouse", 1)];
        // The keyboard is asleep: only the mouse is found, with new data.
        merge(&mut known, vec![("mouse", 2)], |d| d.0);
        assert_eq!(known, vec![("kbd", 1), ("mouse", 2)]);
        merge(&mut known, vec![("pen", 1)], |d| d.0);
        assert_eq!(known, vec![("kbd", 1), ("mouse", 2), ("pen", 1)]);
    }

    #[test]
    fn a_device_renamed_by_a_later_lookup_keeps_one_entry() {
        type Seen = (&'static str, u8, &'static str);
        let key = |d: &Seen| slot_key(d.0, d.1);
        let mut known: Vec<Seen> = vec![("/dev/hidraw7", 2, "MX Master 3S ForMX M")];
        merge(
            &mut known,
            vec![("/dev/hidraw7", 2, "MX Master 3S For Mac")],
            key,
        );
        assert_eq!(known, vec![("/dev/hidraw7", 2, "MX Master 3S For Mac")]);
        // Another slot or receiver is another device.
        merge(
            &mut known,
            vec![("/dev/hidraw8", 2, "MX Master 3S For Mac")],
            key,
        );
        assert_eq!(known.len(), 2);
    }

    type Named = (&'static str, u8, &'static str);

    fn named_key(d: &Named) -> (String, u8) {
        slot_key(d.0, d.1)
    }

    /// A crossing right after the start waits for the first lookup instead
    /// of starting a second one behind it (L16: 25 s on PC2).
    #[test]
    fn the_edge_waits_for_the_first_lookup() {
        let devices = Devices::new(Known::default(), Presence::default());
        assert!(!devices.wait_first_lookup(Duration::from_millis(20)));
        let d = devices.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let empty = Lookup {
                targets: Vec::new(),
                unreadable: Vec::new(),
                away: Vec::new(),
            };
            d.take(&empty, Instant::now());
        });
        assert!(devices.wait_first_lookup(Duration::from_secs(5)));
        t.join().unwrap();
        assert!(devices.wait_first_lookup(Duration::ZERO));
    }

    /// Verifier probe (B1): a device away keeps the name read from it, not
    /// the receiver's shortened one, so its route is found when it is back.
    #[test]
    fn devices_away_keep_the_name_read_from_the_device() {
        let mut known: Vec<Named> = Vec::new();
        let mac = ("/dev/hidraw7", 2, "MX Master 3S For Mac");
        update_known(&mut known, vec![mac], vec![], named_key);
        update_known(
            &mut known,
            vec![],
            vec![("/dev/hidraw7", 2, "MX Master 3S M")],
            named_key,
        );
        assert_eq!(known, vec![mac]);
        // A device never read keeps the receiver's name meanwhile.
        update_known(
            &mut known,
            vec![mac],
            vec![("/dev/hidraw7", 3, "MX KEYS S")],
            named_key,
        );
        assert_eq!(known, vec![mac, ("/dev/hidraw7", 3, "MX KEYS S")]);
    }

    /// Verifier probe (B2): a receiver that is gone (unplugged, or back
    /// under another hidraw number) is forgotten, so the edge does not
    /// fall back to a slow full lookup at every crossing.
    #[test]
    fn a_lookup_forgets_receivers_that_are_gone() {
        let mut known: Vec<Named> = vec![("/dev/hidraw9", 1, "MX Keys S")];
        let keys = ("/dev/hidraw7", 1, "MX Keys S");
        update_known(
            &mut known,
            vec![keys],
            vec![("/dev/hidraw7", 2, "MX Master 3S M")],
            named_key,
        );
        assert_eq!(known, vec![keys, ("/dev/hidraw7", 2, "MX Master 3S M")]);
    }

    /// S7: a device that arrived after the last lookup is read at the edge
    /// (it was left behind before); one the watcher saw leave is skipped
    /// without waiting for it to time out.
    #[test]
    fn the_edge_reads_the_devices_connected_now() {
        type Seen = (&'static str, u8);
        let key = |d: &Seen| slot_key(d.0, d.1);
        let known: Vec<Seen> = vec![
            ("/dev/hidraw7", 1),
            ("/dev/hidraw7", 2),
            ("/dev/hidraw7", 3),
        ];
        let presence = Presence::default();
        let lookup = Instant::now();
        presence.seen("/dev/hidraw7", 1, false, lookup);
        presence.seen("/dev/hidraw7", 2, true, lookup);
        presence.seen("/dev/hidraw7", 3, true, lookup);
        presence.set("/dev/hidraw7", 1, true);
        presence.set("/dev/hidraw7", 3, false);
        assert_eq!(
            connected(&known, &presence, key),
            vec![("/dev/hidraw7", 1), ("/dev/hidraw7", 2)]
        );
    }

    /// A lookup started before the watcher saw a change does not undo it;
    /// a device nobody has seen yet is read (its state is unknown).
    #[test]
    fn an_older_lookup_does_not_undo_what_the_watcher_saw() {
        let presence = Presence::default();
        let lookup = Instant::now();
        presence.set("/dev/hidraw7", 1, true);
        presence.seen("/dev/hidraw7", 1, false, lookup);
        assert_eq!(presence.is_online("/dev/hidraw7", 1), Some(true));
        presence.seen("/dev/hidraw7", 1, false, Instant::now());
        assert_eq!(presence.is_online("/dev/hidraw7", 1), Some(false));
        assert_eq!(presence.is_online("/dev/hidraw8", 1), None);
        let known = vec![("/dev/hidraw8", 1)];
        assert_eq!(connected(&known, &presence, |d| slot_key(d.0, d.1)), known);
    }

    /// Verifier probe (B1): a dry run never moves the pointer.
    #[test]
    fn dry_run_does_not_warp_on_enter() {
        assert_eq!(entry(true, Duration::ZERO), vec![]);
    }

    #[test]
    fn entry_places_the_pointer_inside_the_edge() {
        assert_eq!(entry(false, Duration::ZERO), vec![(40, 540)]);
    }

    /// A late entry (its sender already gave up) is not acted on.
    #[test]
    fn stale_entry_is_ignored() {
        assert_eq!(entry(false, flow::session::ENTER_TIMEOUT / 2), vec![]);
    }

    /// A dry-run daemon does not answer the entry, so the other computer
    /// never switches towards it (review note R3-001).
    #[test]
    fn dry_run_does_not_answer_the_entry() {
        let (ka, kb) = (
            flow::link::generate_keypair().unwrap(),
            flow::link::generate_keypair().unwrap(),
        );
        let la = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let lb = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (aa, ab) = (la.local_addr().unwrap(), lb.local_addr().unwrap());
        let cfg = |peer, keys, peer_key| SessionConfig {
            listen_port: 1,
            peer_address: peer,
            peer_key,
            keys,
            handshake_deadline: Duration::from_millis(500),
        };
        let (a, arx) =
            Session::start(la, cfg(ab, ka.clone(), kb.public.clone()), Local::default()).unwrap();
        let (b, brx) = Session::start(lb, cfg(aa, kb, ka.public), Local::default()).unwrap();
        for rx in [&arx, &brx] {
            loop {
                if let Event::Connected { .. } = rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                    break;
                }
            }
        }
        let a2 = a.clone();
        let sender = std::thread::spawn(move || a2.enter(5000));
        let mut fake = Fake { warps: vec![] };
        let mut state = Some(State {
            edge: Edge::Left,
            dry_run: true,
            screens: fake.screens().unwrap(),
            screens_at: Instant::now(),
            devices: Devices::new(Known::default(), Presence::default()),
            armed: true,
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            drain(&b, &brx, Some(&mut fake), &mut state, &ClipCtx::default());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            sender.join().unwrap().is_err(),
            "the dry run answered the entry"
        );
        assert!(fake.warps.is_empty());
        a.stop();
        b.stop();
    }

    /// Verifier N1: a dry run never writes the clipboard, with or without a
    /// desktop.
    #[test]
    fn dry_run_never_writes_received_clipboard() {
        let clip = ClipCtx::new(true);
        assert!(!received_clipboard(
            &clip,
            flow::message::CLIP_TEXT.into(),
            b"hola".to_vec()
        ));
    }

    fn route(device: &str, channel: u8) -> Route {
        Route {
            device: device.into(),
            channel,
        }
    }

    #[test]
    fn key_switch_leads_to_peer_by_the_reported_channel() {
        let routes = [route("MX Keys S", 2), route("MX Master 3S", 2)];
        // Channel 2 (target 1), name spelled as the receiver does.
        assert!(leads_to_peer("MX KEYS S", 1, &routes));
        // Channel 3 goes elsewhere, even if it names the same receiver.
        assert!(!leads_to_peer("MX KEYS S", 2, &routes));
        // A name the peer did not report: all routes agree on channel 2.
        assert!(leads_to_peer("Other keyboard", 1, &routes));
        let mixed = [route("A", 2), route("B", 3)];
        assert!(!leads_to_peer("C", 1, &mixed));
        assert!(leads_to_peer("b", 2, &mixed));
        // Nothing reported yet: never send.
        assert!(!leads_to_peer("MX Keys S", 1, &[]));
    }
}
