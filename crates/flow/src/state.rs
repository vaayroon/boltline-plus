//! What Flow learned about the devices, kept across restarts.
//!
//! A device tells which receiver and channel lead to a computer only while
//! it is connected there. Without this file, a daemon restarted while the
//! devices are on the other computer knows nothing until they come back,
//! and Flow refuses to switch (for example when a stale channel left by an
//! unpair names the same receiver).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::config::{temp_path, write_new};
use crate::link::{hex, unhex};
use crate::message::Route;
use crate::session::Local;

/// File name in the configuration directory.
pub const FILE: &str = "flow-state.json";

/// This computer's receivers and routes, and the peer's, as last known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Remembered {
    pub own: Local,
    pub peer: Local,
}

#[derive(Serialize, Deserialize)]
struct OnDisk {
    own: LocalOnDisk,
    peer: LocalOnDisk,
}

#[derive(Serialize, Deserialize)]
struct LocalOnDisk {
    receivers: Vec<String>,
    routes: Vec<Route>,
}

impl From<&Local> for LocalOnDisk {
    fn from(l: &Local) -> Self {
        Self {
            receivers: l.receivers.iter().map(|r| hex(r)).collect(),
            routes: l.routes.clone(),
        }
    }
}

impl From<LocalOnDisk> for Local {
    fn from(l: LocalOnDisk) -> Self {
        Self {
            receivers: l
                .receivers
                .iter()
                .filter_map(|s| unhex(s)?.try_into().ok())
                .collect(),
            routes: l.routes,
        }
    }
}

impl Remembered {
    /// Reads the state file in `dir`; a missing file remembers nothing.
    pub fn load(dir: &Path) -> Result<Self, Error> {
        let text = match std::fs::read_to_string(dir.join(FILE)) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        let disk: OnDisk =
            serde_json::from_str(&text).map_err(|e| Error::Config(format!("{FILE}: {e}")))?;
        Ok(Self {
            own: disk.own.into(),
            peer: disk.peer.into(),
        })
    }

    /// Writes the state file in `dir`, through a temporary file and a
    /// rename so that a crash never leaves a truncated file.
    pub fn save(&self, dir: &Path) -> Result<(), Error> {
        std::fs::create_dir_all(dir)?;
        let disk = OnDisk {
            own: (&self.own).into(),
            peer: (&self.peer).into(),
        };
        let text = serde_json::to_string_pretty(&disk).map_err(|e| Error::Config(e.to_string()))?;
        let target = dir.join(FILE);
        let tmp = temp_path(&target);
        let result = write_new(&tmp, &text, false)
            .and_then(|()| std::fs::rename(&tmp, &target).map_err(Error::from));
        let _ = std::fs::remove_file(&tmp);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Route;
    use crate::session::Local;

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("boltline-state-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn local(receiver: u8, routes: &[(&str, u8)]) -> Local {
        Local {
            receivers: vec![[receiver; 6]],
            routes: routes
                .iter()
                .map(|(d, c)| Route {
                    device: (*d).into(),
                    channel: *c,
                })
                .collect(),
        }
    }

    /// S8: what was learned before a restart comes back after it.
    #[test]
    fn routes_survive_a_restart() {
        let dir = scratch("roundtrip");
        let state = Remembered {
            own: local(1, &[("MX Keys S", 1), ("MX Master 3S For Mac", 1)]),
            peer: local(2, &[("MX Keys S", 2)]),
        };
        state.save(&dir).unwrap();
        assert_eq!(Remembered::load(&dir).unwrap(), state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Nothing saved yet: nothing remembered.
    #[test]
    fn no_file_remembers_nothing() {
        let dir = scratch("missing");
        assert_eq!(Remembered::load(&dir).unwrap(), Remembered::default());
    }

    /// A damaged file is an error (the daemon then starts from nothing).
    #[test]
    fn a_damaged_file_is_an_error() {
        let dir = scratch("damaged");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), "{ not json").unwrap();
        assert!(Remembered::load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
