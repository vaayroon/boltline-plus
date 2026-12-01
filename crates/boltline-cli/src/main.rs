//! `boltline`: command line interface for BoltLine+.

use anyhow::bail;
use clap::{Parser, Subcommand};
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
        Command::List => bail!("`list` is not implemented yet"),
        Command::Features { .. } => bail!("`features` is not implemented yet"),
        Command::Switch { .. } => bail!("`switch` is not implemented yet"),
    }
}
