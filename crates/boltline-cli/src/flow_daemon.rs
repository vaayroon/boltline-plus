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
use flow::peer;
use flow::session::{Event, ReceiverId, Session, SessionConfig};
use hidpp::switch::{current_receiver, plan_to_peer};
use hidpp::transport::hidapi::HidBackend;

use crate::{Notice, apply_moves, candidates, switch_targets};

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

/// Starts Flow in a background thread when a computer is paired. Problems
/// are printed; they never stop the Easy-Switch part of the daemon.
pub fn start(dry_run: bool) {
    match prepare() {
        Ok(Some((session, events, side, own))) => {
            std::thread::spawn(move || run(&session, &events, side, own, dry_run));
        }
        Ok(None) => {}
        Err(e) => println!("Flow: not started: {e:#}"),
    }
}

type Prepared = (Session, Receiver<Event>, Edge, Vec<ReceiverId>);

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
        .map(|b| local_receivers(&b))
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

/// Receivers this computer's connected devices are using now.
fn local_receivers(backend: &HidBackend) -> Vec<ReceiverId> {
    let Ok(targets) = switch_targets(backend) else {
        return Vec::new();
    };
    let mut out: Vec<ReceiverId> = Vec::new();
    for c in candidates(&targets) {
        if let Some(r) = current_receiver(&c) {
            if !out.contains(&r) {
                out.push(r);
            }
        }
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
    own_receivers: Vec<ReceiverId>,
}

fn run(
    session: &Session,
    events: &Receiver<Event>,
    edge: Edge,
    mut own_receivers: Vec<ReceiverId>,
    dry_run: bool,
) {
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
            own_receivers: own_receivers.clone(),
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
                own_receivers.clone_from(&st.own_receivers);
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
    let found = local_receivers(&backend);
    if !found.is_empty() && found != state.own_receivers {
        state.own_receivers = found.clone();
        session.set_own_receivers(found);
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
            Event::Enter { position } => {
                let (Some(p), Some(st)) = (pointer.as_deref_mut(), state.as_mut()) else {
                    tracing::debug!("flow: entry ignored, no desktop");
                    continue;
                };
                match edge::entry_point(&st.screens, st.edge, position, INSET) {
                    Some((x, y)) => match p.warp(x, y) {
                        Ok(()) => {
                            st.armed = false;
                            let _ = session.entered();
                            println!("Flow: pointer comes in at ({x}, {y}).");
                        }
                        Err(e) => println!("Flow: cannot place the pointer: {e}"),
                    },
                    None => println!("Flow: no screens to place the pointer on."),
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
    let targets = switch_targets(&backend)?;
    let candidates = candidates(&targets);
    let moves = plan_to_peer(&candidates, &session.peer_receivers())?;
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
    apply_moves(&backend, &targets, &moves)
}
