//! [`Pointer`] backend for the Qtile window manager (X11 and Wayland).
//!
//! Qtile listens on a Unix socket, `$XDG_CACHE_HOME/qtile/qtilesocket.<display>`.
//! A client connects, sends one JSON request
//! `[selectors, command, args, kwargs, lifted]`, closes its write side and
//! reads one JSON reply `[status, result]` (status 0 = success). Pointer
//! position and placement go through the root `eval` command with fixed
//! expressions built here from integers only.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::{Error, Pointer, Screen};

/// Timeout for one request; a healthy Qtile answers in about 1 ms.
const TIMEOUT: Duration = Duration::from_secs(2);

/// Qtile IPC client.
pub struct Qtile {
    socket: PathBuf,
}

impl Qtile {
    /// Uses the socket at `socket`.
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
        }
    }

    /// Finds the socket of the running Qtile from the graphical session
    /// ([`SessionEnv::current`](crate::session_env::SessionEnv::current)).
    pub fn from_env() -> Result<Self, Error> {
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
            .ok_or_else(|| Error::NotFound("neither XDG_CACHE_HOME nor HOME is set".into()))?;
        let env = crate::session_env::SessionEnv::current();
        socket_candidates(
            &cache.join("qtile"),
            env.get("WAYLAND_DISPLAY"),
            env.get("DISPLAY"),
        )
        .into_iter()
        .next()
        .map(Self::new)
        .ok_or_else(|| Error::NotFound("no Qtile IPC socket found".into()))
    }

    /// Runs one command and returns its result.
    fn call(&self, command: &str, args: &[Value]) -> Result<Value, Error> {
        tracing::trace!(command, ?args, "qtile request");
        let mut stream = UnixStream::connect(&self.socket)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.write_all(&encode_request(command, args))?;
        // Qtile reads the request until end of input.
        stream.shutdown(std::net::Shutdown::Write)?;
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply)?;
        decode_reply(&reply)
    }

    /// Runs `eval` with `expression` and returns the text of its value.
    fn eval(&self, expression: &str) -> Result<String, Error> {
        match self.call("eval", &[json!(expression)])? {
            Value::String(text) => Ok(text),
            other => Err(Error::Reply(format!("eval returned {other}"))),
        }
    }
}

/// Socket candidates in Qtile's own order: `WAYLAND_DISPLAY`, `DISPLAY`,
/// then `wayland-0` and `:0` if they exist.
pub fn socket_candidates(
    cache_dir: &Path,
    wayland_display: Option<&str>,
    display: Option<&str>,
) -> Vec<PathBuf> {
    let socket = |name: &str| cache_dir.join(format!("qtilesocket.{name}"));
    let mut out: Vec<PathBuf> = [wayland_display, display]
        .into_iter()
        .flatten()
        .filter(|name| !name.is_empty())
        .map(socket)
        .collect();
    for fallback in ["wayland-0", ":0"] {
        let path = socket(fallback);
        if path.exists() && !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// Builds a request for a root command.
pub fn encode_request(command: &str, args: &[Value]) -> Vec<u8> {
    // `lifted` = true: Qtile converts the JSON argument list itself; without
    // it, commands that are not bound methods fail on a list.
    json!([[], command, args, {}, true])
        .to_string()
        .into_bytes()
}

/// Decodes a reply `[status, result]`.
pub fn decode_reply(bytes: &[u8]) -> Result<Value, Error> {
    if bytes.is_empty() {
        return Err(Error::Reply("empty reply (request rejected)".into()));
    }
    let reply: Value =
        serde_json::from_slice(bytes).map_err(|e| Error::Reply(format!("not JSON: {e}")))?;
    match reply.as_array().map(Vec::as_slice) {
        Some([status, result]) if status == 0 => Ok(result.clone()),
        Some([_, message]) => Err(Error::Command(
            message
                .as_str()
                .map_or_else(|| message.to_string(), str::to_owned),
        )),
        _ => Err(Error::Reply(format!(
            "expected [status, result], got {reply}"
        ))),
    }
}

/// Parses the `get_screens` result.
pub fn parse_screens(result: &Value) -> Result<Vec<Screen>, Error> {
    let bad = || Error::Reply(format!("unexpected get_screens result: {result}"));
    let field = |s: &Value, name: &str| -> Result<i32, Error> {
        s.get(name)
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(bad)
    };
    result
        .as_array()
        .ok_or_else(bad)?
        .iter()
        .map(|s| {
            Ok(Screen {
                x: field(s, "x")?,
                y: field(s, "y")?,
                width: field(s, "width")?,
                height: field(s, "height")?,
            })
        })
        .collect()
}

/// Parses the text Qtile's `eval` returns for a position, such as `(2725, 428)`.
pub fn parse_position(text: &str) -> Result<(i32, i32), Error> {
    let bad = || Error::Reply(format!("unexpected pointer position: {text:?}"));
    let inner = text
        .trim()
        .strip_prefix('(')
        .and_then(|t| t.strip_suffix(')'))
        .ok_or_else(bad)?;
    let (x, y) = inner.split_once(',').ok_or_else(bad)?;
    Ok((
        x.trim().parse().map_err(|_| bad())?,
        y.trim().parse().map_err(|_| bad())?,
    ))
}

impl Pointer for Qtile {
    fn name(&mut self) -> Result<String, Error> {
        Ok(format!("qtile ({})", self.eval("self.core.name")?))
    }

    fn position(&mut self) -> Result<(i32, i32), Error> {
        parse_position(&self.eval("self.core.get_mouse_position()")?)
    }

    fn screens(&mut self) -> Result<Vec<Screen>, Error> {
        parse_screens(&self.call("get_screens", &[])?)
    }

    fn warp(&mut self, x: i32, y: i32) -> Result<(), Error> {
        // Only integers are formatted into the expression.
        self.eval(&format!("self.core.warp_pointer({x}, {y})"))
            .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;

    /// Real `get_screens` reply from PC1 (three 1920x1080 screens).
    const SCREENS_REPLY: &str = r#"[0, [{"index": 0, "group": "a", "x": 1920, "y": 0, "width": 1920, "height": 1080, "gaps": {}}, {"index": 1, "group": "b", "x": 0, "y": 0, "width": 1920, "height": 1080, "gaps": {}}, {"index": 2, "group": "c", "x": 3840, "y": 0, "width": 1920, "height": 1080, "gaps": {}}]]"#;

    fn screen(x: i32) -> Screen {
        Screen {
            x,
            y: 0,
            width: 1920,
            height: 1080,
        }
    }

    #[test]
    fn encodes_lifted_root_request() {
        let req: Value = serde_json::from_slice(&encode_request("eval", &[json!("1")])).unwrap();
        assert_eq!(req, json!([[], "eval", ["1"], {}, true]));
    }

    #[test]
    fn decodes_success_and_errors() {
        assert_eq!(decode_reply(br#"[0, "x11"]"#).unwrap(), json!("x11"));
        assert!(matches!(
            decode_reply(br#"[1, "No such command"]"#),
            Err(Error::Command(m)) if m == "No such command"
        ));
        assert!(matches!(decode_reply(b""), Err(Error::Reply(_))));
        assert!(matches!(decode_reply(b"[0]"), Err(Error::Reply(_))));
    }

    #[test]
    fn parses_real_screens() {
        let result = decode_reply(SCREENS_REPLY.as_bytes()).unwrap();
        assert_eq!(
            parse_screens(&result).unwrap(),
            vec![screen(1920), screen(0), screen(3840)]
        );
        assert!(parse_screens(&json!([{"x": 0}])).is_err());
    }

    #[test]
    fn parses_eval_position() {
        assert_eq!(parse_position("(2725, 428)").unwrap(), (2725, 428));
        assert_eq!(parse_position("(-5, 0)").unwrap(), (-5, 0));
        assert!(parse_position("None").is_err());
    }

    #[test]
    fn lists_sockets_in_qtile_order() {
        let dir = scratch_dir("candidates");
        std::fs::write(dir.join("qtilesocket.:0"), b"").unwrap();
        assert_eq!(
            socket_candidates(&dir, Some("wayland-1"), Some(":1")),
            vec![
                dir.join("qtilesocket.wayland-1"),
                dir.join("qtilesocket.:1"),
                dir.join("qtilesocket.:0"),
            ]
        );
        assert_eq!(
            socket_candidates(&dir, None, None),
            vec![dir.join("qtilesocket.:0")]
        );
    }

    /// Serves one reply per connection and reports each request it got.
    fn fake_qtile(name: &str, replies: Vec<&'static str>) -> (PathBuf, mpsc::Receiver<Value>) {
        let path = scratch_dir(name).join("qtilesocket.test");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req = Vec::new();
                stream.read_to_end(&mut req).unwrap();
                tx.send(serde_json::from_slice(&req).unwrap()).unwrap();
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        (path, rx)
    }

    fn scratch_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("boltline-qtile-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn talks_to_qtile_over_its_socket() {
        let (path, requests) = fake_qtile(
            "session",
            vec![
                r#"[0, "x11"]"#,
                SCREENS_REPLY,
                r#"[0, "(2725, 428)"]"#,
                r#"[0, "None"]"#,
            ],
        );
        let mut q = Qtile::new(&path);

        assert_eq!(q.name().unwrap(), "qtile (x11)");
        assert_eq!(q.screens().unwrap().len(), 3);
        assert_eq!(q.position().unwrap(), (2725, 428));
        q.warp(10, -20).unwrap();

        let sent: Vec<Value> = requests.try_iter().collect();
        assert_eq!(
            sent,
            vec![
                json!([[], "eval", ["self.core.name"], {}, true]),
                json!([[], "get_screens", [], {}, true]),
                json!([[], "eval", ["self.core.get_mouse_position()"], {}, true]),
                json!([[], "eval", ["self.core.warp_pointer(10, -20)"], {}, true]),
            ]
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn missing_socket_is_reported() {
        let q = Qtile::new("/nonexistent/qtilesocket.x");
        assert!(matches!(q.call("get_screens", &[]), Err(Error::Io(_))));
    }
}
