//! The graphical session's variables for a daemon that started before it.
//!
//! A systemd user service can start at boot, before anyone logs in (with
//! lingering), so its own environment names no display. The session tells
//! the user's systemd manager its variables at login; when this process has
//! no display, they are read from there at each use.

/// Variables the desktop backends take from the graphical session.
const VARS: [&str; 3] = ["WAYLAND_DISPLAY", "DISPLAY", "XAUTHORITY"];

/// The session variables in use (a subset of [`VARS`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionEnv {
    vars: Vec<(String, String)>,
}

impl SessionEnv {
    /// Value of `name`, if set and not empty.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
    }

    /// The variables, to pass on to programs started for the session.
    pub fn vars(&self) -> &[(String, String)] {
        &self.vars
    }

    fn has_display(&self) -> bool {
        self.get("WAYLAND_DISPLAY").is_some() || self.get("DISPLAY").is_some()
    }

    /// From this process when it names a display, else from the user's
    /// systemd manager.
    pub fn current() -> Self {
        let own = Self::from_lookup(|name| std::env::var(name).ok());
        choose(own, manager_environment)
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        Self {
            vars: VARS
                .iter()
                .filter_map(|&k| lookup(k).map(|v| (k.to_owned(), v)))
                .collect(),
        }
    }
}

/// `own` when it names a display, else what `manager` reports, if that
/// does; `own` otherwise.
fn choose(own: SessionEnv, manager: impl FnOnce() -> Option<String>) -> SessionEnv {
    if own.has_display() {
        return own;
    }
    match manager().map(|text| parse_show_environment(&text)) {
        Some(found) if found.has_display() => found,
        _ => own,
    }
}

/// The session variables in the output of `systemctl --user
/// show-environment` (`NAME=value` lines). Values systemd had to quote
/// (`$'...'`) are left out: display names and paths never need it.
fn parse_show_environment(text: &str) -> SessionEnv {
    SessionEnv::from_lookup(|name| {
        text.lines()
            .filter_map(|line| line.split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.to_owned())
            .filter(|v| !v.starts_with("$'"))
    })
}

/// The user's systemd manager environment, or `None` if it cannot be read.
fn manager_environment() -> Option<String> {
    use crate::clipboard::{Programs, Run};
    let args = ["--user".to_owned(), "show-environment".to_owned()];
    match Programs::default().output("systemctl", &args, 256 << 10) {
        Ok(Some(out)) => Some(String::from_utf8_lossy(&out).into_owned()),
        Ok(None) => None,
        Err(e) => {
            tracing::debug!(error = %e, "cannot read the systemd user environment");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANAGER: &str =
        "HOME=/home/u\nDISPLAY=:0\nXAUTHORITY=/run/user/1000/gdm/Xauthority\nLANG=$'es_ES.UTF-8'\n";

    #[test]
    fn reads_only_session_variables_from_the_manager_output() {
        let env = parse_show_environment(MANAGER);
        assert_eq!(env.get("DISPLAY"), Some(":0"));
        assert_eq!(env.get("XAUTHORITY"), Some("/run/user/1000/gdm/Xauthority"));
        assert_eq!(env.get("HOME"), None);
        assert_eq!(env.get("WAYLAND_DISPLAY"), None);
        assert_eq!(env.vars().len(), 2);
        let quoted = parse_show_environment("WAYLAND_DISPLAY=$'wayland-1'\n");
        assert_eq!(quoted.get("WAYLAND_DISPLAY"), None);
    }

    #[test]
    fn own_display_wins_and_the_manager_is_not_asked() {
        let own = SessionEnv::from_lookup(|k| (k == "WAYLAND_DISPLAY").then(|| "wayland-1".into()));
        let env = choose(own.clone(), || panic!("manager asked"));
        assert_eq!(env, own);
    }

    /// A service started before login: no display of its own, the
    /// manager's once the session told it.
    #[test]
    fn without_a_display_the_manager_environment_is_used() {
        let own = SessionEnv::from_lookup(|_| None);
        assert_eq!(
            choose(own.clone(), || Some(MANAGER.into())).get("DISPLAY"),
            Some(":0")
        );
        // Before login, or no manager: still no display.
        assert_eq!(choose(own.clone(), || Some("HOME=/home/u\n".into())), own);
        assert_eq!(choose(own.clone(), || None), own);
        // An empty value is no display.
        let empty = SessionEnv::from_lookup(|k| (k == "DISPLAY").then(String::new));
        assert_eq!(
            choose(empty, || Some(MANAGER.into())).get("DISPLAY"),
            Some(":0")
        );
    }
}
