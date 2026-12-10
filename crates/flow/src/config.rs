//! Flow configuration and identity files, under
//! `$XDG_CONFIG_HOME/boltline/` (default `~/.config/boltline/`).
//!
//! - `flow-key`: this computer's key pair (private and public key in
//!   hexadecimal, one per line), mode 0600.
//! - `flow.toml`: listen port and the paired peer.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::link::{Keypair, generate_keypair, hex, unhex};

/// Default TCP port of the link.
pub const DEFAULT_PORT: u16 = 58710;

/// Side of this computer's screen where the peer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// The paired computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    /// Host name or IP address, with optional `:port`.
    pub address: String,
    /// Public key in hexadecimal.
    pub key: String,
    /// Where the peer is, seen from this computer.
    pub side: Option<Side>,
}

/// Contents of `flow.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_port")]
    pub port: u16,
    /// Share the clipboard with the peer (send at a hand-over, accept what
    /// it sends). Written only when off, so older versions read the file.
    #[serde(default = "on", skip_serializing_if = "is_on")]
    pub clipboard: bool,
    pub peer: Option<Peer>,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn on() -> bool {
    true
}

fn is_on(value: &bool) -> bool {
    *value
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            clipboard: true,
            peer: None,
        }
    }
}

/// Directory of the configuration files.
pub fn config_dir() -> Result<PathBuf, Error> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join("boltline"))
        .ok_or_else(|| Error::Config("neither XDG_CONFIG_HOME nor HOME is set".into()))
}

impl Config {
    /// Reads `flow.toml` in `dir`; a missing file gives the defaults.
    pub fn load(dir: &Path) -> Result<Self, Error> {
        let path = dir.join("flow.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let config: Self = toml::from_str(&text)
                    .map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
                if config.port == 0 {
                    return Err(Error::Config(format!(
                        "{}: port 0 is not valid",
                        path.display()
                    )));
                }
                Ok(config)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes `flow.toml` in `dir`, through a temporary file and a rename so
    /// that a crash never leaves a truncated file.
    ///
    /// A symbolic link (for example from a dotfiles manager) is followed, so
    /// the file it points to is replaced, and the file keeps its mode.
    pub fn save(&self, dir: &Path) -> Result<(), Error> {
        std::fs::create_dir_all(dir)?;
        let text = toml::to_string(self).map_err(|e| Error::Config(e.to_string()))?;
        let link = dir.join("flow.toml");
        let target = match std::fs::read_link(&link) {
            // Also a dangling link: write where it points.
            Ok(to) if to.is_absolute() => to,
            Ok(to) => dir.join(to),
            Err(_) => link,
        };
        let mode = std::fs::metadata(&target).ok().map(|m| m.permissions());
        let tmp = temp_path(&target);
        let result = write_new(&tmp, &text, false)
            .and_then(|()| match mode {
                Some(p) => std::fs::set_permissions(&tmp, p).map_err(Error::from),
                None => Ok(()),
            })
            .and_then(|()| std::fs::rename(&tmp, &target).map_err(Error::from));
        let _ = std::fs::remove_file(&tmp);
        result
    }
}

/// Reads this computer's key pair from `dir`, creating it on first use.
///
/// On Unix, a key file that group or others can read is refused: the
/// private key may have leaked, and the user must decide what to do.
pub fn load_or_create_identity(dir: &Path) -> Result<Keypair, Error> {
    let path = dir.join("flow-key");
    match read_identity(&path) {
        Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            let keys = generate_keypair()?;
            std::fs::create_dir_all(dir)?;
            match write_private(
                &path,
                &format!("{}\n{}\n", hex(&keys.private), hex(&keys.public)),
            ) {
                Ok(()) => Ok(keys),
                // Another process created it first: use that one.
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    read_identity(&path)
                }
                Err(e) => Err(e),
            }
        }
        other => other,
    }
}

fn read_identity(path: &Path) -> Result<Keypair, Error> {
    let text = std::fs::read_to_string(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)?.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(Error::Config(format!(
                "{} can be read by other users (mode 0{mode:o}); \
                 if nobody else had access, run `chmod 600` on it, \
                 otherwise delete it and pair again",
                path.display()
            )));
        }
    }
    let bad = || Error::Config(format!("{} is not a valid key file", path.display()));
    let mut lines = text.lines().map(str::trim);
    let private = lines.next().and_then(unhex).ok_or_else(bad)?;
    let public = lines.next().and_then(unhex).ok_or_else(bad)?;
    if private.len() != 32 || public.len() != 32 {
        return Err(bad());
    }
    Ok(Keypair { private, public })
}

/// Creates `path` readable only by its owner (on Unix) with `text`, or
/// fails with `AlreadyExists`. The file appears complete or not at all: it
/// is written under a temporary name, then linked into place.
///
/// On file systems without hard links, the file is created in place
/// instead (then a crash while writing can leave it incomplete).
fn write_private(path: &Path, text: &str) -> Result<(), Error> {
    let tmp = temp_path(path);
    let result = write_new(&tmp, text, true).and_then(|()| match std::fs::hard_link(&tmp, path) {
        Ok(()) => Ok(()),
        // File systems without hard links (FAT, some FUSE and network
        // mounts) answer "not permitted" or "unsupported".
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Unsupported
            ) =>
        {
            tracing::debug!(error = %e, "no hard link, writing the key file in place");
            write_new(path, text, true)
        }
        Err(e) => Err(e.into()),
    });
    let _ = std::fs::remove_file(&tmp);
    result
}

pub(crate) fn temp_path(path: &Path) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".tmp-{}-{nanos}", std::process::id()));
    path.with_file_name(name)
}

pub(crate) fn write_new(path: &Path, text: &str, private: bool) -> Result<(), Error> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options.open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("boltline-flow-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn clipboard_sharing_is_on_by_default_and_saved_only_when_off() {
        let dir = scratch("clipboard");
        assert!(Config::load(&dir).unwrap().clipboard);
        // Files written by older versions have no `clipboard` key.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("flow.toml"), "port = 58710\n").unwrap();
        assert!(Config::load(&dir).unwrap().clipboard);
        let mut cfg = Config::default();
        cfg.save(&dir).unwrap();
        let on = std::fs::read_to_string(dir.join("flow.toml")).unwrap();
        assert!(!on.contains("clipboard"), "{on}");
        cfg.clipboard = false;
        cfg.save(&dir).unwrap();
        let off = std::fs::read_to_string(dir.join("flow.toml")).unwrap();
        assert!(off.contains("clipboard = false"), "{off}");
        assert_eq!(Config::load(&dir).unwrap(), cfg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_config_gives_defaults_and_saved_config_round_trips() {
        let dir = scratch("config");
        assert_eq!(Config::load(&dir).unwrap(), Config::default());
        let cfg = Config {
            port: 60000,
            clipboard: true,
            peer: Some(Peer {
                address: "192.168.1.20".into(),
                key: "ab".repeat(32),
                side: Some(Side::Left),
            }),
        };
        cfg.save(&dir).unwrap();
        let text = std::fs::read_to_string(dir.join("flow.toml")).unwrap();
        assert!(text.contains("side = \"left\""), "{text}");
        assert_eq!(Config::load(&dir).unwrap(), cfg);
        std::fs::write(dir.join("flow.toml"), "port = \"x\"").unwrap();
        assert!(matches!(Config::load(&dir), Err(Error::Config(_))));
        std::fs::write(dir.join("flow.toml"), "prot = 60000").unwrap();
        assert!(matches!(Config::load(&dir), Err(Error::Config(_))));
        std::fs::write(
            dir.join("flow.toml"),
            "[peer]\naddress = \"h\"\nkey = \"ab\"\nsid = \"left\"",
        )
        .unwrap();
        assert!(matches!(Config::load(&dir), Err(Error::Config(_))));
        std::fs::write(dir.join("flow.toml"), "port = 0").unwrap();
        assert!(matches!(Config::load(&dir), Err(Error::Config(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn save_follows_a_symlink_and_keeps_the_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("symlink");
        let real = scratch("symlink-target");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("flow.toml"), "port = 60000\n").unwrap();
        std::fs::set_permissions(
            real.join("flow.toml"),
            std::fs::Permissions::from_mode(0o640),
        )
        .unwrap();
        std::os::unix::fs::symlink(real.join("flow.toml"), dir.join("flow.toml")).unwrap();

        let mut cfg = Config::load(&dir).unwrap();
        cfg.port = 60001;
        cfg.save(&dir).unwrap();

        assert!(
            std::fs::symlink_metadata(dir.join("flow.toml"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(Config::load(&real).unwrap().port, 60001);
        let mode = std::fs::metadata(real.join("flow.toml"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o640);
        // A dangling link is followed too: its target gets created.
        std::fs::remove_file(real.join("flow.toml")).unwrap();
        cfg.save(&dir).unwrap();
        assert!(
            std::fs::symlink_metadata(dir.join("flow.toml"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(Config::load(&real).unwrap().port, 60001);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&real);
    }

    #[test]
    fn identity_is_created_once_and_private() {
        let dir = scratch("identity");
        let first = load_or_create_identity(&dir).unwrap();
        assert_eq!(first.public.len(), 32);
        assert_eq!(load_or_create_identity(&dir).unwrap(), first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("flow-key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join("flow-key");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(
                matches!(load_or_create_identity(&dir), Err(Error::Config(m)) if m.contains("other users"))
            );
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        std::fs::write(dir.join("flow-key"), "nothex\n").unwrap();
        assert!(matches!(
            load_or_create_identity(&dir),
            Err(Error::Config(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
