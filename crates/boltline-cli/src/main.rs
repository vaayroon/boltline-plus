//! `boltline`: command line interface for BoltLine+.

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use hidpp::Channel;
use hidpp::device::{Battery, ChargingStatus, Device, HostInfo, Presence};
use hidpp::discovery::{DeviceDetails, DeviceEntry, Node, devices, discover};
use hidpp::feature;
use hidpp::transport::hidapi::HidBackend;
use tracing_subscriber::EnvFilter;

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
    /// Switch keyboard and mouse to another Easy-Switch channel.
    Switch {
        /// Target channel (1-3).
        channel: u8,
    },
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
        Command::Switch { .. } => bail!("`switch` is not implemented yet"),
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
                println!(
                    "{kind} {:04x}:{:04x} at {} ({} connected)",
                    interface.vendor_id,
                    interface.product_id,
                    interface.path(),
                    connected.map_or("?".into(), |c| c.to_string())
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
