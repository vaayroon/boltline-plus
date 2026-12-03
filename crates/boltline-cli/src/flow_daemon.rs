//! Flow inside `boltline daemon`: when the pointer reaches the outer edge
//! facing the paired computer, the peer places its pointer and keyboard and
//! mouse move there with Change Host (see `docs/flow.md`).

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use anyhow::Context;
use desktop::edge::{self, Edge};
use desktop::{Pointer, Screen};
use flow::config::{Config, Side, config_dir, load_or_create_identity};
use flow::link::unhex;
use flow::message::Route;
use flow::peer;
use flow::session::{Event, Local, Session, SessionConfig};
use hidpp::switch::{current_receiver, plan_to_peer};
use hidpp::transport::hidapi::HidBackend;

use crate::{Notice, apply_moves, candidates, switch_targets, switch_targets_checked};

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

/// Wait before trying to start Flow again after a problem.
const START_RETRY: Duration = Duration::from_secs(10);

/// Starts Flow in a background thread when a computer is paired. Problems
/// (port in use, address not resolving) are printed once and retried; they
/// never stop the Easy-Switch part of the daemon.
pub fn start(dry_run: bool) {
    std::thread::spawn(move || {
        let mut problem = Notice::default();
        loop {
            match prepare() {
                Ok(Some((session, events, side, own))) => {
                    return run(&session, &events, side, own, dry_run);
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
}

type Prepared = (Session, Receiver<Event>, Edge, Local);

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
    let own = HidBackend::new()
        .map(|b| local_info(&b))
        .unwrap_or_default();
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
    println!(
        "Flow: paired computer {} on the {} side.",
        peer_cfg.address,
        format!("{side:?}").to_lowercase()
    );
    Ok(Some((session, events, edge_of(side), own)))
}

/// Receivers this computer's connected devices use now, and the channel
/// each of them uses to reach this computer.
fn local_info(backend: &HidBackend) -> Local {
    let Ok(targets) = switch_targets(backend) else {
        return Local::default();
    };
    let mut out = Local::default();
    for c in candidates(&targets) {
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
    /// False right after a switch or an entry, until the pointer moves away
    /// from the edge: one crossing gives one switch.
    armed: bool,
    own: Local,
}

fn run(session: &Session, events: &Receiver<Event>, edge: Edge, mut own: Local, dry_run: bool) {
    let mut desktop_problem = Notice::default();
    let mut receivers_at = Instant::now();
    loop {
        let mut pointer = match open_desktop() {
            Ok(p) => p,
            Err(e) => {
                if let Some(m) = desktop_problem.update(e.to_string()) {
                    println!("Flow: waiting for the desktop ({m}).");
                }
                drain(session, events, None, &mut None);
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
            armed: true,
            own: own.clone(),
        });
        loop {
            if let Err(e) = step(session, events, pointer.as_mut(), &mut state) {
                println!("Flow: desktop lost ({e}); looking for it again.");
                break;
            }
            if receivers_at.elapsed() >= RECEIVERS_EVERY {
                receivers_at = Instant::now();
                let st = state.as_mut().expect("set above");
                refresh_receivers(session, st);
                own.clone_from(&st.own);
            }
            std::thread::sleep(POLL);
        }
    }
}

/// Looks up this computer's receivers again and tells the peer when they
/// changed. Devices away on the other computer report nothing: the last
/// known list is kept.
fn refresh_receivers(session: &Session, state: &mut State) {
    let Ok(backend) = HidBackend::new() else {
        return;
    };
    let found = local_info(&backend);
    if !found.routes.is_empty() && found != state.own {
        state.own = found.clone();
        session.set_own(found);
    }
}

/// Handles link events; with a desktop, also places the entering pointer.
fn drain(
    session: &Session,
    events: &Receiver<Event>,
    mut pointer: Option<&mut dyn Pointer>,
    state: &mut Option<State>,
) {
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Connected { address } => println!("Flow: connected to {address}."),
            Event::Disconnected { reason } => println!("Flow: disconnected ({reason})."),
            Event::PeerReceivers(list) => tracing::debug!(?list, "flow: peer receivers"),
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
) -> Result<(), desktop::Error> {
    {
        let st = state.as_mut().expect("state is set while watching");
        if st.screens_at.elapsed() >= SCREENS_EVERY {
            st.screens = pointer.screens()?;
            st.screens_at = Instant::now();
        }
    }
    drain(session, events, Some(&mut *pointer), state);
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
    Ok(())
}

/// The pointer reached the edge: check everything, then hand over.
fn cross(session: &Session, st: &State, position: u16) -> anyhow::Result<()> {
    if !session.is_connected() {
        anyhow::bail!("the other computer is not connected");
    }
    let backend = HidBackend::new()?;
    let (targets, unreadable) = switch_targets_checked(&backend)?;
    if !unreadable.is_empty() {
        // All devices or none: a device that cannot be read now could be
        // left behind.
        anyhow::bail!("cannot read {} right now", unreadable.join(", "));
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
            armed: true,
            own: Local::default(),
        });
        drain(&session, &events, Some(&mut fake), &mut state);
        session.stop();
        fake.warps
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
            armed: true,
            own: Local::default(),
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            drain(&b, &brx, Some(&mut fake), &mut state);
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
}
