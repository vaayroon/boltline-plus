//! `boltline`: command line interface for BoltLine+.

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use hidpp::device::Presence;
use hidpp::discovery::{Node, discover};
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
        /// Device to inspect.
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
        Command::Features { .. } => bail!("`features` is not implemented yet"),
        Command::Switch { .. } => bail!("`switch` is not implemented yet"),
    }
}

fn presence(p: Presence) -> String {
    match p {
        Presence::Online(v) => format!("online (HID++ {v})"),
        Presence::Unreachable => "offline".into(),
        Presence::Hidpp10Only => "HID++ 1.0 only".into(),
    }
}

fn list() -> anyhow::Result<()> {
    let backend = HidBackend::new().context("cannot initialise HID access")?;
    let nodes = discover(&backend);
    if nodes.is_empty() {
        println!("No Logitech HID++ devices found (check permissions: see udev/README).");
        return Ok(());
    }
    for node in nodes {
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
                    let p = &d.pairing;
                    println!(
                        "  [{}] {:<16} {:?} wpid={:04X} serial={} {}",
                        p.slot,
                        p.name.as_deref().unwrap_or("?"),
                        p.kind,
                        p.wpid,
                        p.serial,
                        presence(d.presence)
                    );
                }
            }
            Node::Direct {
                interface,
                presence: p,
            } => println!(
                "{:?} device {} {:04x}:{:04x} at {} {}",
                interface.bus,
                interface.product.as_deref().unwrap_or("?"),
                interface.vendor_id,
                interface.product_id,
                interface.path(),
                presence(p)
            ),
        }
    }
    Ok(())
}
