//! Clipboard access for Flow: read what is copied here, write what the other
//! computer copied. Text and PNG images.
//!
//! The Unix backend runs the standard tools of each session type instead of
//! speaking the protocols itself: `wl-paste` / `wl-copy` (wl-clipboard) on
//! Wayland and `xclip` on X11. Both copy tools stay in the background to
//! serve the content, as a normal copy does.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::Error;
use crate::session_env::SessionEnv;

/// Largest text read or written, in bytes.
pub const TEXT_MAX: usize = 1 << 20;
/// Largest PNG image read or written, in bytes.
pub const PNG_MAX: usize = 16 << 20;
/// MIME type of PNG images.
pub const PNG: &str = "image/png";

/// Time allowed for one tool run (the program that owns the clipboard
/// produces the content on request).
const TIMEOUT: Duration = Duration::from_secs(3);

/// Clipboard content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Clip {
    Text(String),
    /// PNG image bytes.
    Png(Vec<u8>),
}

impl Clip {
    /// Size of the content in bytes.
    pub fn len(&self) -> usize {
        match self {
            Self::Text(t) => t.len(),
            Self::Png(p) => p.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Access to the clipboard of the local desktop.
pub trait Clipboard {
    /// Name of the backend, for logs (for example `wl-clipboard`).
    fn name(&self) -> &str;
    /// Types offered by the current content (MIME types or X11 targets).
    fn types(&mut self) -> Result<Vec<String>, Error>;
    /// Current content: an image if one is offered, else text. `None` when
    /// nothing usable is copied.
    fn read(&mut self) -> Result<Option<Clip>, Error>;
    /// Replaces the content.
    fn write(&mut self, clip: &Clip) -> Result<(), Error>;
}

/// What to read, chosen from the offered types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Png,
    /// Text, through this type.
    Text(String),
}

/// Text types in order of preference.
const TEXT_TYPES: &[&str] = &[
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];

/// Chooses what to read: a PNG image if offered, else the best text type.
pub fn pick(types: &[String]) -> Option<Pick> {
    if types.iter().any(|t| t == PNG) {
        return Some(Pick::Png);
    }
    TEXT_TYPES
        .iter()
        .find(|want| types.iter().any(|t| t == *want))
        .map(|t| Pick::Text((*t).to_owned()))
}

/// First bytes of every PNG file.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Largest list of offered types read.
const TYPES_MAX: usize = 64 << 10;

/// Refuses content over the limits, and images that are not PNG.
pub fn check(clip: &Clip) -> Result<(), Error> {
    match clip {
        Clip::Text(t) if t.len() > TEXT_MAX => Err(Error::Reply(format!(
            "text of {} bytes is over the {TEXT_MAX}-byte limit",
            t.len()
        ))),
        Clip::Png(p) if p.len() > PNG_MAX => Err(Error::Reply(format!(
            "image of {} bytes is over the {PNG_MAX}-byte limit",
            p.len()
        ))),
        Clip::Png(p) if !p.starts_with(PNG_SIGNATURE) => {
            Err(Error::Reply("image is not a PNG".into()))
        }
        _ => Ok(()),
    }
}

/// Which tools to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    Wayland,
    X11,
}

impl Session {
    /// Session type from the environment: Wayland when `WAYLAND_DISPLAY`
    /// is set, X11 when `DISPLAY` is.
    pub fn detect(wayland_display: Option<&str>, display: Option<&str>) -> Option<Self> {
        let set = |v: Option<&str>| v.is_some_and(|v| !v.is_empty());
        if set(wayland_display) {
            Some(Self::Wayland)
        } else if set(display) {
            Some(Self::X11)
        } else {
            None
        }
    }

    /// Program and arguments that list the offered types.
    fn types_command(self) -> (&'static str, Vec<String>) {
        match self {
            Self::Wayland => ("wl-paste", args(&["--list-types"])),
            Self::X11 => (
                "xclip",
                args(&["-selection", "clipboard", "-o", "-t", "TARGETS"]),
            ),
        }
    }

    /// Program and arguments that print the content as `ty`.
    fn read_command(self, ty: &str) -> (&'static str, Vec<String>) {
        match self {
            Self::Wayland => ("wl-paste", args(&["--no-newline", "--type", ty])),
            Self::X11 => ("xclip", args(&["-selection", "clipboard", "-o", "-t", ty])),
        }
    }

    /// Program and arguments that take new content of type `ty` on stdin.
    fn write_command(self, ty: &str) -> (&'static str, Vec<String>) {
        match self {
            Self::Wayland => ("wl-copy", args(&["--type", ty])),
            Self::X11 => ("xclip", args(&["-selection", "clipboard", "-i", "-t", ty])),
        }
    }

    /// Type used to write text.
    fn text_type(self) -> &'static str {
        match self {
            Self::Wayland => "text/plain;charset=utf-8",
            Self::X11 => "UTF8_STRING",
        }
    }
}

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|a| (*a).to_owned()).collect()
}

/// Runs a program: with `input` on stdin, returning at most `max` bytes of
/// its output. Implemented by [`Tools`] for real programs, faked in tests.
pub trait Run {
    /// Runs and returns stdout. An exit status other than success is
    /// `Ok(None)` (the tools use it for "nothing copied").
    fn output(
        &mut self,
        program: &str,
        args: &[String],
        max: usize,
    ) -> Result<Option<Vec<u8>>, Error>;
    /// Runs with `input` on stdin, output discarded (the copy tools leave a
    /// process in the background that keeps their output open).
    fn input(&mut self, program: &str, args: &[String], input: &[u8]) -> Result<(), Error>;
}

/// Runs real programs with a timeout, with the session variables they
/// need (see [`SessionEnv`]).
#[derive(Debug, Clone, Default)]
pub struct Programs {
    env: Vec<(String, String)>,
}

impl Programs {
    /// Programs started with the variables of `env`.
    pub fn new(env: &SessionEnv) -> Self {
        Self {
            env: env.vars().to_vec(),
        }
    }
}

impl Run for Programs {
    fn output(
        &mut self,
        program: &str,
        args: &[String],
        max: usize,
    ) -> Result<Option<Vec<u8>>, Error> {
        let deadline = Instant::now() + TIMEOUT;
        let mut child = Command::new(program)
            .args(args)
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            // One byte more than allowed tells "too big" from "just fits".
            let read = (&mut stdout).take(max as u64 + 1).read_to_end(&mut buf);
            let _ = tx.send(read.map(|_| buf));
        });
        let buf = match rx.recv_timeout(TIMEOUT) {
            Ok(read) => read,
            Err(_) => {
                stop(&mut child);
                return Err(Error::Command(format!("{program} did not finish in time")));
            }
        };
        let buf = match buf {
            Ok(b) if b.len() > max => {
                stop(&mut child);
                return Err(Error::Command(format!(
                    "{program}: content larger than {max} bytes"
                )));
            }
            Ok(b) => b,
            Err(e) => {
                stop(&mut child);
                return Err(e.into());
            }
        };
        let status = wait_until(&mut child, deadline, program)?;
        Ok(status.success().then_some(buf))
    }

    fn input(&mut self, program: &str, args: &[String], input: &[u8]) -> Result<(), Error> {
        let deadline = Instant::now() + TIMEOUT;
        let mut child = Command::new(program)
            .args(args)
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let data = input.to_vec();
        // A thread, so a program that stops reading cannot block us past
        // the deadline; closing stdin (end of the thread) ends the input.
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
        let status = wait_until(&mut child, deadline, program)?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::Command(format!("{program} failed ({status})")))
        }
    }
}

/// Waits for `child` until `deadline`; kills it after that.
fn wait_until(
    child: &mut std::process::Child,
    deadline: Instant,
    program: &str,
) -> Result<std::process::ExitStatus, Error> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            stop(child);
            return Err(Error::Command(format!("{program} did not finish in time")));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn stop(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// [`Clipboard`] backend over the session's command-line tools.
pub struct Tools<R = Programs> {
    session: Session,
    run: R,
}

impl Tools<Programs> {
    /// Backend for the graphical session ([`SessionEnv::current`]).
    pub fn from_env() -> Result<Self, Error> {
        let env = SessionEnv::current();
        let session = Session::detect(env.get("WAYLAND_DISPLAY"), env.get("DISPLAY"))
            .ok_or_else(|| Error::NotFound("neither WAYLAND_DISPLAY nor DISPLAY is set".into()))?;
        Ok(Self::new(session, Programs::new(&env)))
    }
}

impl<R: Run> Tools<R> {
    pub fn new(session: Session, run: R) -> Self {
        Self { session, run }
    }
}

impl<R: Run> Clipboard for Tools<R> {
    fn name(&self) -> &str {
        match self.session {
            Session::Wayland => "wl-clipboard",
            Session::X11 => "xclip",
        }
    }

    fn types(&mut self) -> Result<Vec<String>, Error> {
        let (program, args) = self.session.types_command();
        let Some(out) = self.run.output(program, &args, TYPES_MAX)? else {
            return Ok(Vec::new()); // nothing copied
        };
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect())
    }

    fn read(&mut self) -> Result<Option<Clip>, Error> {
        let Some(what) = pick(&self.types()?) else {
            return Ok(None);
        };
        let (ty, max) = match &what {
            Pick::Png => (PNG, PNG_MAX),
            Pick::Text(t) => (t.as_str(), TEXT_MAX),
        };
        let (program, args) = self.session.read_command(ty);
        let Some(bytes) = self.run.output(program, &args, max)? else {
            return Ok(None); // gone between the two reads
        };
        let clip = match what {
            Pick::Png if bytes.starts_with(PNG_SIGNATURE) => Clip::Png(bytes),
            Pick::Png => return Err(Error::Reply("clipboard image is not a PNG".into())),
            Pick::Text(_) => Clip::Text(
                String::from_utf8(bytes)
                    .map_err(|_| Error::Reply("clipboard text is not UTF-8".into()))?,
            ),
        };
        Ok((!clip.is_empty()).then_some(clip))
    }

    fn write(&mut self, clip: &Clip) -> Result<(), Error> {
        check(clip)?;
        let (ty, bytes) = match clip {
            Clip::Text(t) => (self.session.text_type(), t.as_bytes()),
            Clip::Png(p) => (PNG, p.as_slice()),
        };
        let (program, args) = self.session.write_command(ty);
        self.run.input(program, &args, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn picks_png_first_then_the_best_text_type() {
        assert_eq!(
            pick(&s(&["text/html", "image/png", "text/plain"])),
            Some(Pick::Png)
        );
        assert_eq!(
            pick(&s(&["TARGETS", "STRING", "UTF8_STRING"])),
            Some(Pick::Text("UTF8_STRING".into()))
        );
        assert_eq!(
            pick(&s(&["text/plain", "text/plain;charset=utf-8"])),
            Some(Pick::Text("text/plain;charset=utf-8".into()))
        );
        assert_eq!(pick(&s(&["text/uri-list", "image/jpeg"])), None);
        assert_eq!(pick(&[]), None);
    }

    #[test]
    fn wayland_wins_when_both_displays_are_set() {
        assert_eq!(
            Session::detect(Some("wayland-0"), Some(":0")),
            Some(Session::Wayland)
        );
        assert_eq!(Session::detect(None, Some(":0")), Some(Session::X11));
        assert_eq!(Session::detect(Some(""), Some(":1")), Some(Session::X11));
        assert_eq!(Session::detect(None, None), None);
    }

    /// Records calls and answers from a script.
    #[derive(Default)]
    struct Fake {
        calls: Vec<String>,
        inputs: Vec<Vec<u8>>,
        replies: Vec<Option<Vec<u8>>>,
    }

    impl Run for Fake {
        fn output(
            &mut self,
            program: &str,
            args: &[String],
            max: usize,
        ) -> Result<Option<Vec<u8>>, Error> {
            self.calls
                .push(format!("{program} {} <={max}", args.join(" ")));
            Ok(self.replies.remove(0))
        }

        fn input(&mut self, program: &str, args: &[String], input: &[u8]) -> Result<(), Error> {
            self.calls.push(format!("{program} {}", args.join(" ")));
            self.inputs.push(input.to_vec());
            Ok(())
        }
    }

    fn tools(session: Session, replies: Vec<Option<&[u8]>>) -> Tools<Fake> {
        Tools::new(
            session,
            Fake {
                replies: replies.into_iter().map(|r| r.map(<[u8]>::to_vec)).collect(),
                ..Fake::default()
            },
        )
    }

    #[test]
    fn wayland_reads_text_with_wl_paste() {
        let mut t = tools(
            Session::Wayland,
            vec![
                Some(b"text/plain\ntext/plain;charset=utf-8\n"),
                Some("hola ñ".as_bytes()),
            ],
        );
        assert_eq!(t.read().unwrap(), Some(Clip::Text("hola ñ".into())));
        assert_eq!(
            t.run.calls,
            vec![
                format!("wl-paste --list-types <={}", 64 << 10),
                format!("wl-paste --no-newline --type text/plain;charset=utf-8 <={TEXT_MAX}"),
            ]
        );
    }

    #[test]
    fn x11_reads_an_image_with_xclip() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let mut t = tools(
            Session::X11,
            vec![Some(b"TARGETS\nimage/png\nUTF8_STRING\n"), Some(png)],
        );
        assert_eq!(t.read().unwrap(), Some(Clip::Png(png.to_vec())));
        assert_eq!(
            t.run.calls,
            vec![
                format!("xclip -selection clipboard -o -t TARGETS <={}", 64 << 10),
                format!("xclip -selection clipboard -o -t image/png <={PNG_MAX}"),
            ]
        );
    }

    #[test]
    fn nothing_copied_or_nothing_usable_reads_none() {
        let mut empty = tools(Session::Wayland, vec![None]);
        assert_eq!(empty.read().unwrap(), None);
        let mut files = tools(Session::X11, vec![Some(b"TARGETS\ntext/uri-list\n")]);
        assert_eq!(files.read().unwrap(), None);
        assert_eq!(files.run.calls.len(), 1);
    }

    #[test]
    fn text_that_is_not_utf8_or_a_fake_png_is_refused() {
        let mut bad_text = tools(
            Session::X11,
            vec![Some(b"UTF8_STRING\n"), Some(b"\xff\xfe")],
        );
        assert!(bad_text.read().is_err());
        let mut fake_png = tools(Session::X11, vec![Some(b"image/png\n"), Some(b"GIF89a")]);
        assert!(fake_png.read().is_err());
    }

    #[test]
    fn writes_go_to_the_copy_tool_with_the_type() {
        let mut w = tools(Session::Wayland, vec![]);
        w.write(&Clip::Text("hi".into())).unwrap();
        w.write(&Clip::Png(b"\x89PNG\r\n\x1a\n".to_vec())).unwrap();
        assert_eq!(
            w.run.calls,
            vec![
                "wl-copy --type text/plain;charset=utf-8",
                "wl-copy --type image/png"
            ]
        );
        let mut x = tools(Session::X11, vec![]);
        x.write(&Clip::Text("hi".into())).unwrap();
        assert_eq!(
            x.run.calls,
            vec!["xclip -selection clipboard -i -t UTF8_STRING"]
        );
        assert_eq!(x.run.inputs, vec![b"hi".to_vec()]);
    }

    #[test]
    fn oversized_content_is_not_written() {
        let mut w = tools(Session::Wayland, vec![]);
        assert!(w.write(&Clip::Text("x".repeat(TEXT_MAX + 1))).is_err());
        assert!(w.run.calls.is_empty());
    }

    #[test]
    fn programs_pass_input_cap_output_and_time_out() {
        let mut p = Programs::default();
        assert_eq!(
            p.output("printf", &s(&["abc"]), 10).unwrap(),
            Some(b"abc".to_vec())
        );
        assert!(
            p.output("printf", &s(&["abcdef"]), 3).is_err(),
            "over the cap"
        );
        assert_eq!(p.output("false", &[], 10).unwrap(), None);
        let started = Instant::now();
        assert!(p.output("sleep", &s(&["10"]), 10).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        p.input("cat", &[], b"data").unwrap();
        assert!(p.output("no-such-program-boltline", &[], 10).is_err());
    }
}
