//! Desktop integration for BoltLine+: where the pointer is, how the screens
//! are laid out, and placing the pointer.
//!
//! Each desktop or operating system gets its own [`Pointer`] backend behind
//! `cfg`. The first backend talks to the Qtile window manager, which offers
//! the same commands on X11 and Wayland. [`clipboard`] reads and writes
//! the clipboard (text and PNG images) for Flow.

#[cfg(unix)]
pub mod clipboard;
pub mod edge;
#[cfg(unix)]
pub mod qtile;
#[cfg(unix)]
pub mod session_env;

/// A screen in desktop coordinates (pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Error from a desktop backend.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("desktop backend not found: {0}")]
    NotFound(String),
    #[error("desktop backend I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("desktop backend replied with an error: {0}")]
    Command(String),
    #[error("unexpected reply from the desktop backend: {0}")]
    Reply(String),
}

/// Access to the pointer and screen layout of the local desktop.
pub trait Pointer {
    /// Name of the backend, for logs (for example `qtile (x11)`).
    fn name(&mut self) -> Result<String, Error>;
    /// Current pointer position in desktop coordinates.
    fn position(&mut self) -> Result<(i32, i32), Error>;
    /// Screens of the desktop.
    fn screens(&mut self) -> Result<Vec<Screen>, Error>;
    /// Moves the pointer to `(x, y)` in desktop coordinates.
    fn warp(&mut self, x: i32, y: i32) -> Result<(), Error>;
}
