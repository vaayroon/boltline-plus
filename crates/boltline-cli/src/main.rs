//! `boltline`: command line interface for BoltLine+.

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use hidpp::device::{Battery, ChargingStatus, Device, HostInfo, HostSlot, Presence};
use hidpp::discovery::{DeviceDetails, DeviceEntry, Node, devices, discover};
use hidpp::feature;
use hidpp::pairing::{self, DiscoveredDevice, Session};
use hidpp::receiver::ReceiverKind;
use hidpp::switch::{Move, SwitchCandidate, plan};
use hidpp::sync::{Event, Follower, TrackedDevice, watch};
use hidpp::transport::hidapi::{HidBackend, HidapiTransport};
use hidpp::{Channel, RECEIVER_INDEX};
use tracing_subscriber::EnvFilter;

#[cfg(unix)]
mod flow_clip;
mod flow_daemon;

#[derive(Debug, Parser)]
#[command(
    name = "boltline",
    version,
    about = "Manage Logitech HID++ devices (Bolt, Bluetooth)"
)]
struct Cli {
    /// Increase log verbosity (-v debug, -vv trace). `RUST_LOG` overrides it.
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    verbose: u8,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List receivers and devices with battery and current channel.
    List,
    /// List the HID++ 2.0 features supported by a device.
    Features {
        /// Device to inspect: number shown by `list` or part of its name.
        device: String,
    },
    /// Switch every Easy-Switch device (keyboard and mouse) to another channel.
    ///
    /// Refuses unless every device confirms that the target channel has a
    /// paired host, and refuses a channel paired with the receiver the
    /// devices are using now (it cannot lead to another computer).
    Switch {
        /// Target channel, as printed on the device (1-3).
        channel: u8,
        /// Show what would happen without switching.
        #[arg(long)]
        dry_run: bool,
        /// Do not ask for confirmation.
        #[arg(short, long)]
        yes: bool,
    },
    /// Keep devices together: when one device changes channel with its
    /// Easy-Switch key, move the other devices on the same receiver too.
    ///
    /// A device follows only if every other device confirms that the target
    /// channel has a paired host that is not the receiver it uses now. Runs
    /// until interrupted (Ctrl+C); if the receiver is missing or unplugged,
    /// it waits and looks for it again.
    ///
    /// With a paired computer (`boltline flow pair`, `boltline flow side`),
    /// also Flow: at the screen edge facing that computer, keyboard and
    /// mouse switch to it when its daemon answers, and the clipboard goes
    /// with them (also when the keyboard's Easy-Switch key leads there; see
    /// docs/flow.md).
    Daemon {
        /// Report what would be switched without switching.
        #[arg(long)]
        dry_run: bool,
    },
    /// Pair a device in pairing mode with the Bolt receiver.
    ///
    /// Put the device in pairing mode first: select the Easy-Switch channel
    /// to use and hold its key until the light blinks fast. The pairing is
    /// stored on that channel and replaces the host it had. Asks for
    /// confirmation before pairing.
    Pair {
        /// Seconds to look for a device in pairing mode.
        #[arg(long, default_value_t = 30)]
        timeout: u8,
    },
    /// Link with the other computer for Flow (pairing and checks).
    #[command(subcommand)]
    Flow(FlowCommand),
    /// Show the desktop backend, the screens, the pointer position and what
    /// the clipboard offers.
    ///
    /// Read-only (the clipboard content is not printed). Supported desktops:
    /// Qtile (X11 and Wayland); clipboard through wl-clipboard (Wayland) or
    /// xclip (X11).
    Desktop,
    /// Remove a device from its Bolt receiver.
    ///
    /// The device stops working on the Easy-Switch channel paired with this
    /// receiver until it is paired again. Asks for confirmation.
    Unpair {
        /// Device to remove: number shown by `list` or part of its name.
        device: String,
        /// Do not ask for confirmation.
        #[arg(short, long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
enum FlowCommand {
    /// Pair with the other computer, once.
    ///
    /// Run `boltline flow pair` on one computer (it waits), then
    /// `boltline flow pair <address>` on the other. Both show a 6-digit code:
    /// confirm only if the codes are the same on both screens.
    Pair {
        /// Address of the computer that is waiting (host or IP, optional :port).
        address: Option<String>,
        /// Side of this computer's screens where the other computer is.
        #[arg(long, value_enum)]
        side: Option<SideArg>,
    },
    /// Answer the paired computer's checks until interrupted (Ctrl+C).
    Serve,
    /// Check that the paired computer answers, through the encrypted link.
    Ping,
    /// Set the side of this computer's screens where the paired computer is.
    ///
    /// The pointer goes to the other computer through the outer edge of all
    /// screens on that side. Run it on both computers (opposite sides).
    Side {
        #[arg(value_enum)]
        side: SideArg,
    },
    /// Show or set clipboard sharing with the paired computer.
    ///
    /// On (the default), the clipboard goes with the pointer at each
    /// hand-over and what the other computer sends is written here. Off,
    /// this computer neither sends its clipboard nor accepts the other's.
    /// The running daemon applies a change at the next hand-over.
    Clipboard {
        #[arg(value_enum)]
        state: Option<OnOff>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum OnOff {
    On,
    Off,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum SideArg {
    Left,
    Right,
    Top,
    Bottom,
}

impl From<SideArg> for flow::config::Side {
    fn from(s: SideArg) -> Self {
        match s {
            SideArg::Left => Self::Left,
            SideArg::Right => Self::Right,
            SideArg::Top => Self::Top,
            SideArg::Bottom => Self::Bottom,
        }
    }
}

fn init_tracing(verbose: u8) {
    let default = match verbose {
        0 => "warn",
        1 => "debug",
        _ => "trace",
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    init_tracing(cli.verbose);

    match cli.command {
        Command::List => list(),
        Command::Features { device } => features(&device),
        Command::Switch {
            channel,
            dry_run,
            yes,
        } => switch(channel, dry_run, yes),
        Command::Daemon { dry_run } => daemon(dry_run),
        Command::Pair { timeout } => pair(timeout),
        Command::Unpair { device, yes } => unpair(&device, yes),
        Command::Desktop => desktop_info(),
        Command::Flow(cmd) => flow_command(cmd),
    }
}

fn backend() -> anyhow::Result<HidBackend> {
    HidBackend::new().context("cannot initialise HID access")
}

fn presence(p: Presence) -> String {
    match p {
        Presence::Online(v) => format!("online, HID++ {v}"),
        Presence::Unreachable => "offline".into(),
        Presence::Hidpp10Only => "HID++ 1.0 only".into(),
    }
}

fn battery(b: Option<Battery>) -> String {
    let Some(b) = b else {
        return "battery ?".into();
    };
    let pct = b.percent.map_or("?".into(), |p| format!("{p}%"));
    match b.charging {
        ChargingStatus::Discharging => format!("battery {pct}"),
        ChargingStatus::Charging => format!("battery {pct} (charging)"),
        ChargingStatus::Full => format!("battery {pct} (full)"),
        ChargingStatus::Error => format!("battery {pct} (charging error)"),
        ChargingStatus::Unknown(s) => format!("battery {pct} (status {s})"),
    }
}

fn channel(h: Option<HostInfo>) -> String {
    h.map_or("channel ?".into(), |h| {
        format!("channel {}/{}", h.current + 1, h.count)
    })
}

fn details_line(p: Presence, d: Option<&DeviceDetails>) -> String {
    match d {
        Some(d) => format!(
            "{}, {}, {}",
            presence(p),
            battery(d.battery),
            channel(d.host)
        ),
        None => presence(p),
    }
}

fn list() -> anyhow::Result<()> {
    let nodes = discover(&backend()?);
    if nodes.is_empty() {
        println!("No Logitech HID++ devices found (on Linux, check udev/README.md).");
        return Ok(());
    }
    let mut number = 0;
    for node in &nodes {
        match node {
            Node::Receiver {
                interface,
                kind,
                connected,
                devices,
            } => {
                let kind =
                    kind.map_or("Unknown receiver".to_owned(), |k| format!("{k:?} receiver"));
                let online = devices
                    .iter()
                    .filter(|d| matches!(d.presence, Presence::Online(_)))
                    .count();
                tracing::debug!(?connected, "receiver register 0x02 count");
                println!(
                    "{kind} {:04x}:{:04x} at {} ({online}/{} devices online)",
                    interface.vendor_id,
                    interface.product_id,
                    interface.path(),
                    devices.len()
                );
                for d in devices {
                    number += 1;
                    let p = &d.pairing;
                    let name = d
                        .details
                        .as_ref()
                        .and_then(|x| x.name.as_deref())
                        .or(p.name.as_deref())
                        .unwrap_or("?");
                    println!(
                        "  {number}. {name} [slot {}, {:?}, wpid {:04X}] {}",
                        p.slot,
                        p.kind,
                        p.wpid,
                        details_line(d.presence, d.details.as_ref())
                    );
                }
            }
            Node::Direct {
                interface,
                presence: p,
                details,
            } => {
                number += 1;
                let name = details
                    .as_ref()
                    .and_then(|x| x.name.as_deref())
                    .or(interface.product.as_deref())
                    .unwrap_or("?");
                println!(
                    "{number}. {name} [{:?} {:04x}:{:04x} at {}] {}",
                    interface.bus,
                    interface.vendor_id,
                    interface.product_id,
                    interface.path(),
                    details_line(*p, details.as_ref())
                );
            }
        }
    }
    Ok(())
}

/// Picks one device by list number or case-insensitive name substring.
fn select<'a>(entries: &'a [DeviceEntry], selector: &str) -> anyhow::Result<&'a DeviceEntry> {
    if let Ok(n) = selector.parse::<usize>() {
        return entries
            .get(n.wrapping_sub(1))
            .with_context(|| format!("no device number {n} (see `boltline list`)"));
    }
    let needle = selector.to_lowercase();
    let matches: Vec<_> = entries
        .iter()
        .filter(|e| e.name.to_lowercase().contains(&needle))
        .collect();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => bail!("no device matches {selector:?} (see `boltline list`)"),
        many => bail!(
            "{selector:?} matches several devices: {}",
            many.iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn features(selector: &str) -> anyhow::Result<()> {
    let backend = backend()?;
    let entries = devices(&discover(&backend));
    let entry = select(&entries, selector)?;
    if !matches!(entry.presence, Presence::Online(_)) {
        bail!(
            "{} is not reachable ({})",
            entry.name,
            presence(entry.presence)
        );
    }
    let mut ch = Channel::new(backend.open(&entry.address.interface)?);
    let list = Device::new(&mut ch, entry.address.index)
        .features()
        .with_context(|| format!("cannot read features of {}", entry.name))?;
    println!("{} ({} features)", entry.name, list.len());
    println!("  idx  id      ver  flags  name");
    for f in list {
        let mut flags = String::new();
        if f.flags.obsolete() {
            flags.push('O');
        }
        if f.flags.hidden() {
            flags.push('H');
        }
        if f.flags.engineering() {
            flags.push('E');
        }
        println!(
            "  {:>3}  {:#06x}  {:>3}  {:<5}  {}",
            f.index,
            f.id,
            f.version,
            flags,
            feature::name(f.id).unwrap_or("?")
        );
    }
    Ok(())
}

/// A device that supports Easy-Switch, with its channel state.
struct SwitchTarget {
    entry: DeviceEntry,
    host: HostInfo,
    /// Pairing state per channel, `None` if it could not be read.
    slots: Option<Vec<HostSlot>>,
}

/// Connected devices that support Easy-Switch, with their channels.
fn switch_targets(backend: &HidBackend) -> anyhow::Result<Vec<SwitchTarget>> {
    Ok(lookup_targets(backend)?.targets)
}

/// What a full device lookup found.
struct Lookup {
    /// Connected devices with Easy-Switch.
    targets: Vec<SwitchTarget>,
    /// Names of connected devices whose details could not be read at all
    /// (they may support Easy-Switch).
    unreadable: Vec<String>,
    /// Devices paired with a receiver but not connected now.
    away: Vec<DeviceEntry>,
}

/// Looks up every device: like [`switch_targets`], plus the devices that
/// could not be read and those away.
fn lookup_targets(backend: &HidBackend) -> anyhow::Result<Lookup> {
    let mut out = Lookup {
        targets: Vec::new(),
        unreadable: Vec::new(),
        away: Vec::new(),
    };
    for entry in devices(&discover(backend)) {
        if matches!(entry.presence, Presence::Online(_)) && entry.details.is_none() {
            out.unreadable.push(entry.name.clone());
            continue;
        }
        if entry.presence == Presence::Unreachable {
            out.away.push(entry);
            continue;
        }
        let Some(host) = entry.details.as_ref().and_then(|d| d.host) else {
            continue;
        };
        let mut ch = Channel::new(backend.open(&entry.address.interface)?);
        let slots = Device::new(&mut ch, entry.address.index)
            .host_slots()
            .map_err(|err| {
                // A device that just left for another computer: expected.
                if err.is_device_away() {
                    tracing::debug!(device = %entry.name, error = %err, "cannot read host slots");
                } else {
                    tracing::warn!(device = %entry.name, error = %err, "cannot read host slots");
                }
            })
            .ok();
        out.targets.push(SwitchTarget { entry, host, slots });
    }
    Ok(out)
}

/// Reads the channels of devices found by an earlier lookup again, without
/// looking for devices: a few requests per device, fast enough to run when
/// the pointer reaches the edge. Fails if any of them does not answer.
fn reread_targets(
    backend: &HidBackend,
    entries: &[DeviceEntry],
) -> anyhow::Result<Vec<SwitchTarget>> {
    entries
        .iter()
        .map(|entry| {
            let mut ch = Channel::new(backend.open(&entry.address.interface)?);
            let mut dev = Device::new(&mut ch, entry.address.index);
            let host = dev
                .host_info()
                .with_context(|| format!("cannot read {}", entry.name))?;
            let slots = dev
                .host_slots()
                .with_context(|| format!("cannot read the channels of {}", entry.name))?;
            Ok(SwitchTarget {
                entry: entry.clone(),
                host,
                slots: Some(slots),
            })
        })
        .collect()
}

fn candidates(targets: &[SwitchTarget]) -> Vec<SwitchCandidate<'_>> {
    targets
        .iter()
        .map(|t| SwitchCandidate {
            name: &t.entry.name,
            host: t.host,
            slots: t.slots.clone(),
        })
        .collect()
}

/// Sends Change Host for each validated move, stopping at the first
/// failure (devices already switched stay switched: they no longer answer
/// here, so they cannot be brought back from this computer).
fn apply_moves(
    backend: &HidBackend,
    targets: &[SwitchTarget],
    moves: &[Move<'_>],
) -> anyhow::Result<()> {
    for m in moves {
        let e = &targets
            .iter()
            .find(|t| t.entry.name == m.name)
            .expect("move comes from targets")
            .entry;
        let mut ch = Channel::new(backend.open(&e.address.interface)?);
        Device::new(&mut ch, e.address.index)
            .set_current_host(m.to)
            .with_context(|| format!("cannot switch {}", e.name))?;
        println!("{}: switched to channel {}", m.name, m.to + 1);
    }
    Ok(())
}

fn switch(channel: u8, dry_run: bool, yes: bool) -> anyhow::Result<()> {
    let backend = backend()?;
    let targets = switch_targets(&backend)?;
    let candidates = candidates(&targets);
    let moves = plan(&candidates, channel)?;
    if moves.is_empty() {
        println!("All devices are already on channel {channel}.");
        return Ok(());
    }
    for m in &moves {
        println!(
            "{}: channel {} -> {} (host paired)",
            m.name,
            m.from + 1,
            m.to + 1
        );
    }
    if dry_run {
        println!("Dry run: nothing switched.");
        return Ok(());
    }
    if !yes && !confirm(channel)? {
        println!("Cancelled.");
        return Ok(());
    }
    apply_moves(&backend, &targets, &moves)
}

fn confirm(channel: u8) -> anyhow::Result<bool> {
    use std::io::Write;
    println!(
        "These devices will stop controlling this computer and move to the host on channel {channel}."
    );
    println!("To come back, press the Easy-Switch button of the previous channel on each device.");
    print!("Type 'yes' to continue: ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(answer.trim().eq_ignore_ascii_case("yes"))
}

/// Wait between discovery attempts while no suitable receiver is present.
const DAEMON_RETRY: std::time::Duration = std::time::Duration::from_secs(5);
/// How long the daemon waits on one receiver before polling the next.
const POLL_SLICE: std::time::Duration = std::time::Duration::from_millis(100);

/// Prints a status line only when it differs from the previous one, so a
/// condition that persists across retries is reported once.
#[derive(Default)]
struct Notice {
    last: Option<String>,
}

impl Notice {
    /// Returns `message` if it should be printed now.
    fn update(&mut self, message: String) -> Option<String> {
        if self.last.as_ref() == Some(&message) {
            return None;
        }
        self.last = Some(message.clone());
        Some(message)
    }

    fn clear(&mut self) {
        self.last = None;
    }
}

fn daemon(dry_run: bool) -> anyhow::Result<()> {
    let mut backend = backend()?;
    let flow = flow_daemon::start(dry_run);
    let mut status = Notice::default();
    let mut refresh_error = Notice::default();
    loop {
        let (mut followers, paths, problems) = discover_followers(&backend, dry_run);
        if followers.is_empty() {
            let message = if problems.is_empty() {
                "Waiting for a receiver with two or more paired devices...".to_owned()
            } else {
                format!(
                    "Cannot open receiver: {} (check the udev rule, see udev/README.md). Retrying.",
                    problems.join("; ")
                )
            };
            if let Some(m) = status.update(message) {
                println!("{m}");
            }
        } else {
            status.clear();
            let err = watch(&mut followers, POLL_SLICE, |i, event| {
                print_event(event);
                match event {
                    // Flow reads at the edge only the devices connected now.
                    Event::Connection { index, link_up, .. } => {
                        flow.presence.set(&paths[i], *index, *link_up);
                    }
                    // Flow sends the clipboard when the key leads to its peer.
                    Event::HostChange { device, target } => {
                        let _ = flow.key_switches.send(flow_daemon::KeySwitch {
                            device: device.clone(),
                            target: *target,
                            at: std::time::Instant::now(),
                        });
                    }
                    _ => {}
                }
            });
            println!("Receiver lost ({err}); looking for it again.");
        }
        drop(followers);
        std::thread::sleep(DAEMON_RETRY);
        match backend.refresh() {
            Ok(()) => refresh_error.clear(),
            Err(e) => {
                if let Some(m) = refresh_error.update(e.to_string()) {
                    tracing::warn!(error = %m, "cannot refresh the HID device list");
                }
            }
        }
    }
}

/// One follower per receiver with two or more paired devices, the path of
/// each one's receiver, and the receivers that could not be opened.
fn discover_followers(
    backend: &HidBackend,
    dry_run: bool,
) -> (Vec<Follower<HidapiTransport>>, Vec<String>, Vec<String>) {
    let mut out = Vec::new();
    let mut paths = Vec::new();
    let mut problems = Vec::new();
    for node in discover(backend) {
        let Node::Receiver {
            interface, devices, ..
        } = node
        else {
            continue;
        };
        if devices.len() < 2 {
            continue;
        }
        let tracked: Vec<TrackedDevice> = devices
            .iter()
            .map(|d| TrackedDevice {
                index: d.pairing.slot,
                name: d
                    .details
                    .as_ref()
                    .and_then(|x| x.name.clone())
                    .or_else(|| d.pairing.name.clone())
                    .unwrap_or_else(|| format!("slot {}", d.pairing.slot)),
                online: matches!(d.presence, Presence::Online(_)),
            })
            .collect();
        let transport = match backend.open(&interface) {
            Ok(t) => t,
            Err(e) => {
                problems.push(format!("{}: {e}", interface.path()));
                continue;
            }
        };
        println!(
            "Watching {} ({}){}",
            interface.path(),
            tracked
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            if dry_run { " [dry run]" } else { "" }
        );
        out.push(Follower::new(Channel::new(transport), tracked, dry_run));
        paths.push(interface.path());
    }
    (out, paths, problems)
}

fn print_event(event: &Event) {
    match event {
        Event::Connection {
            device, link_up, ..
        } => {
            let state = if *link_up {
                "connected"
            } else {
                "disconnected"
            };
            println!("{device}: {state}");
        }
        Event::HostChange { device, target } => {
            println!("{device}: Easy-Switch to channel {}", target + 1);
        }
        Event::Followed { moves, dry_run } => {
            for m in moves {
                let verb = if *dry_run { "would follow" } else { "follows" };
                println!(
                    "{}: {verb}, channel {} -> {}",
                    m.device,
                    m.from + 1,
                    m.to + 1
                );
            }
        }
        Event::NothingToFollow => println!("No other device to move."),
        Event::Refused(e) => println!("Not following: {e}"),
    }
}

/// Seconds to wait for the passkey to be entered and the pairing to finish.
const PAIRING_TIMEOUT_S: u64 = 90;

fn pair(timeout: u8) -> anyhow::Result<()> {
    let backend = backend()?;
    let interface = discover(&backend)
        .into_iter()
        .find_map(|n| match n {
            Node::Receiver {
                interface,
                kind: Some(ReceiverKind::Bolt),
                ..
            } => Some(interface),
            _ => None,
        })
        .context("no Bolt receiver found (on Linux, check udev/README.md)")?;
    let mut ch = Channel::new(backend.open(&interface)?);
    let mut session = Session::new(&mut ch);

    println!("Put the device in pairing mode: select the Easy-Switch channel to use");
    println!("and hold its key until the light blinks fast.");
    session
        .start_discovery(timeout)
        .context("cannot start discovery")?;
    println!("Looking for devices in pairing mode ({timeout} s)...");
    let device = match wait_for_device(&mut session, timeout) {
        Ok(d) => d,
        Err(e) => {
            let _ = session.cancel_discovery();
            return Err(e);
        }
    };
    let address: Vec<String> = device
        .info
        .address
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    println!(
        "Found {} ({:?}, wpid {:04X}, address {}).",
        device.name,
        device.info.kind,
        device.info.wpid,
        address.join(":")
    );
    if !confirm_pair(&device)? {
        let _ = session.cancel_discovery();
        println!("Cancelled. The device leaves pairing mode on its own.");
        return Ok(());
    }
    if let Err(e) = session.pair(&device) {
        let _ = session.cancel_discovery();
        return Err(anyhow::Error::new(e).context("cannot start pairing"));
    }
    let result = wait_for_pairing(&mut session, &device);
    if result.is_err() {
        let _ = session.cancel_pairing();
    }
    result
}

fn wait_for_device(
    session: &mut Session<'_, HidapiTransport>,
    timeout: u8,
) -> anyhow::Result<DiscoveredDevice> {
    use std::time::{Duration, Instant};
    // A few seconds of grace: notifications can arrive late.
    let deadline = Instant::now() + Duration::from_secs(u64::from(timeout) + 5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match session.next_event(remaining)? {
            Some(pairing::Event::Found(d)) => return Ok(d),
            Some(pairing::Event::DiscoveryEnded(Some(e))) => bail!("discovery ended: {e:?}"),
            Some(pairing::Event::DiscoveryEnded(None)) => bail!("no device in pairing mode found"),
            Some(_) => {}
            None => bail!("no device in pairing mode found"),
        }
    }
}

fn wait_for_pairing(
    session: &mut Session<'_, HidapiTransport>,
    device: &DiscoveredDevice,
) -> anyhow::Result<()> {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(PAIRING_TIMEOUT_S);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match session.next_event(remaining)? {
            Some(pairing::Event::Passkey(passkey)) => print_passkey(device, &passkey),
            Some(pairing::Event::Paired { slot }) => {
                println!("Paired {} in receiver slot {slot}.", device.name);
                return Ok(());
            }
            Some(pairing::Event::PairingEnded { state, error }) => {
                bail!("pairing failed (status {state:#04x}, error {error:?})")
            }
            Some(_) => {}
            None => bail!("pairing timed out"),
        }
    }
}

fn print_passkey(device: &DiscoveredDevice, passkey: &str) {
    if pairing::is_keyboard_auth(device.info.authentication) {
        println!("On {}, type {passkey} and press Enter.", device.name);
        return;
    }
    match pairing::mouse_clicks(passkey) {
        Some(clicks) => {
            let spelled: Vec<&str> = clicks
                .chars()
                .map(|c| if c == 'R' { "right" } else { "left" })
                .collect();
            println!("On {}, click in this order:", device.name);
            println!("  {}", spelled.join(", "));
            println!("then press left and right together.");
        }
        None => println!("Passkey: {passkey}"),
    }
}

fn confirm_pair(device: &DiscoveredDevice) -> anyhow::Result<bool> {
    println!(
        "{} will be paired with this receiver on its selected Easy-Switch channel,",
        device.name
    );
    println!("replacing the host stored on that channel.");
    confirm_yes("Type 'yes' to pair: ")
}

fn unpair(selector: &str, yes: bool) -> anyhow::Result<()> {
    let backend = backend()?;
    let nodes = discover(&backend);
    let entries = devices(&nodes);
    let entry = select(&entries, selector)?;
    let on_bolt = nodes.iter().any(|n| {
        matches!(n, Node::Receiver {
            interface,
            kind: Some(ReceiverKind::Bolt),
            ..
        } if interface.path() == entry.address.interface.path())
    });
    if entry.address.index == RECEIVER_INDEX || !on_bolt {
        bail!("{} is not paired with a Bolt receiver", entry.name);
    }
    let slot = entry.address.index;
    println!(
        "{} will be removed from slot {slot} of the receiver. It stops working",
        entry.name
    );
    println!("on the Easy-Switch channel paired with this receiver until it is paired again.");
    if matches!(entry.presence, Presence::Online(_)) {
        println!("It is connected now: you lose it on this computer right away.");
    }
    if !yes && !confirm_yes("Type 'yes' to unpair: ")? {
        println!("Cancelled.");
        return Ok(());
    }
    let mut ch = Channel::new(backend.open(&entry.address.interface)?);
    Session::new(&mut ch)
        .unpair(slot)
        .with_context(|| format!("cannot unpair {}", entry.name))?;
    println!("Unpaired {} from receiver slot {slot}.", entry.name);
    Ok(())
}

#[cfg(unix)]
fn desktop_info() -> anyhow::Result<()> {
    use desktop::Pointer;
    let mut pointer = desktop::qtile::Qtile::from_env()
        .context("no supported desktop found (supported: Qtile)")?;
    println!("Backend: {}", pointer.name()?);
    for (i, s) in pointer.screens()?.iter().enumerate() {
        println!(
            "  screen {i}: {}x{} at ({}, {})",
            s.width, s.height, s.x, s.y
        );
    }
    let (x, y) = pointer.position()?;
    println!("Pointer: ({x}, {y})");
    // Never fatal: Flow works without the clipboard.
    match clipboard_info() {
        Ok(line) => println!("{line}"),
        Err(e) => println!("Clipboard: unavailable ({e:#})"),
    }
    Ok(())
}

#[cfg(unix)]
fn clipboard_info() -> anyhow::Result<String> {
    use desktop::clipboard::{Clip, Clipboard, Tools};
    let mut clip = Tools::from_env()?;
    let types = clip.types()?;
    let would_send = match clip.read()? {
        Some(Clip::Text(t)) => format!("text ({} bytes)", t.len()),
        Some(Clip::Png(p)) => format!("PNG image ({} bytes)", p.len()),
        None => "nothing".into(),
    };
    Ok(format!(
        "Clipboard: {}, offers [{}]; Flow would send {would_send}",
        clip.name(),
        types.join(", ")
    ))
}

#[cfg(not(unix))]
fn desktop_info() -> anyhow::Result<()> {
    bail!("no desktop backend for this operating system yet")
}

fn flow_command(cmd: FlowCommand) -> anyhow::Result<()> {
    use flow::config::{Config, Peer, config_dir, load_or_create_identity};
    use flow::link::{hex, unhex};
    use flow::peer;

    let dir = config_dir()?;
    let mut config = Config::load(&dir)?;
    match cmd {
        FlowCommand::Pair { address, side } => {
            let keys = load_or_create_identity(&dir)?;
            let pairing = match address {
                Some(address) => {
                    let target = peer::resolve(&address, config.port)?;
                    println!("Connecting to {target}...");
                    peer::pair_connect(target, &keys, config.port)?
                }
                None => {
                    let listener = std::net::TcpListener::bind(("0.0.0.0", config.port))
                        .with_context(|| format!("cannot listen on port {}", config.port))?;
                    match local_ip() {
                        Some(ip) => println!(
                            "Waiting on port {}. On the other computer run: boltline flow pair {ip}",
                            config.port
                        ),
                        None => println!("Waiting on port {}.", config.port),
                    }
                    peer::pair_accept(&listener, &keys, config.port)?
                }
            };
            println!("Connected to {}.", pairing.address);
            println!("Pairing code: {}", pairing.code);
            if config.peer.is_some() {
                println!("This replaces the computer paired before.");
            }
            if !confirm_yes("Type 'yes' if the other computer shows the same code: ")? {
                println!("Cancelled. Nothing was saved.");
                return Ok(());
            }
            config.peer = Some(Peer {
                address: pairing.address.to_string(),
                key: hex(&pairing.key),
                side: side.map(Into::into),
            });
            config.save(&dir)?;
            println!("Paired. Saved in {}.", dir.join("flow.toml").display());
            Ok(())
        }
        FlowCommand::Serve => {
            let peer_cfg = config
                .peer
                .context("no paired computer: run `boltline flow pair` first")?;
            let pinned = unhex(&peer_cfg.key).context("invalid peer key in flow.toml")?;
            let keys = load_or_create_identity(&dir)?;
            let listener = std::net::TcpListener::bind(("0.0.0.0", config.port))
                .with_context(|| format!("cannot listen on port {}", config.port))?;
            println!("Answering {} on port {}.", peer_cfg.address, config.port);
            for stream in listener.incoming() {
                let stream = match stream {
                    Ok(stream) => stream,
                    Err(e) => {
                        println!("Could not accept a connection: {e}");
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        continue;
                    }
                };
                let from = stream.peer_addr().ok();
                match peer::serve_one(stream, &keys, &pinned, config.port) {
                    Ok(()) => {
                        println!("Checked by {}.", from.map_or("?".into(), |a| a.to_string()))
                    }
                    Err(e) => println!(
                        "Refused {}: {e}",
                        from.map_or("?".into(), |a| a.to_string())
                    ),
                }
            }
            Ok(())
        }
        FlowCommand::Side { side } => {
            let peer_cfg = config
                .peer
                .as_mut()
                .context("no paired computer: run `boltline flow pair` first")?;
            peer_cfg.side = Some(side.into());
            config.save(&dir)?;
            println!(
                "The paired computer is now on the {} side. Saved in {}.",
                format!("{side:?}").to_lowercase(),
                dir.join("flow.toml").display()
            );
            Ok(())
        }
        FlowCommand::Clipboard { state } => {
            let path = dir.join("flow.toml");
            match state {
                None => println!(
                    "Clipboard sharing: {}.",
                    if config.clipboard { "on" } else { "off" }
                ),
                Some(state) => {
                    config.clipboard = state == OnOff::On;
                    config.save(&dir)?;
                    println!(
                        "Clipboard sharing is now {}. Saved in {}.",
                        if config.clipboard { "on" } else { "off" },
                        path.display()
                    );
                }
            }
            Ok(())
        }
        FlowCommand::Ping => {
            let peer_cfg = config
                .peer
                .context("no paired computer: run `boltline flow pair` first")?;
            let pinned = unhex(&peer_cfg.key).context("invalid peer key in flow.toml")?;
            let target = peer::resolve(&peer_cfg.address, config.port)?;
            let keys = load_or_create_identity(&dir)?;
            let rtt = peer::ping(target, &keys, &pinned, config.port)
                .with_context(|| format!("{} does not answer", peer_cfg.address))?;
            println!(
                "{} answers ({:.1} ms).",
                peer_cfg.address,
                rtt.as_secs_f64() * 1000.0
            );
            Ok(())
        }
    }
}

/// This computer's address on the local network, as seen by the routing
/// table (no packet is sent).
fn local_ip() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    socket.local_addr().ok().map(|a| a.ip())
}

fn confirm_yes(prompt: &str) -> anyhow::Result<bool> {
    use std::io::Write;
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(answer.trim().eq_ignore_ascii_case("yes"))
}

#[cfg(test)]
mod tests {
    use super::Notice;

    #[test]
    fn notice_reports_a_persisting_condition_once() {
        let mut n = Notice::default();
        assert_eq!(n.update("waiting".into()).as_deref(), Some("waiting"));
        assert_eq!(n.update("waiting".into()), None);
        assert_eq!(
            n.update("cannot open".into()).as_deref(),
            Some("cannot open")
        );
        n.clear();
        assert_eq!(
            n.update("cannot open".into()).as_deref(),
            Some("cannot open")
        );
    }
}
