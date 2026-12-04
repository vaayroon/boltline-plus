//! Clipboard for Flow: after a hand-over the clipboard goes with the
//! pointer, and content received from the other computer is written here
//! (see `docs/flow.md`). Reading and writing run in their own threads: the
//! copy tools may take a moment and the pointer thread must keep answering.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex, PoisonError};

use desktop::clipboard::{Clip, Clipboard, Tools};
use flow::message::{CLIP_PNG, CLIP_TEXT};
use flow::session::Session;

/// Fingerprint of the content both computers last had in common (sent or
/// received), so it is not sent again unchanged.
#[derive(Clone, Default)]
pub struct Synced(Arc<Mutex<Option<u64>>>);

impl Synced {
    fn get(&self) -> Option<u64> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, value: u64) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(value);
    }
}

fn fingerprint(mime: &str, data: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    mime.hash(&mut h);
    data.hash(&mut h);
    h.finish()
}

/// Short description for the log; never the content.
fn describe(mime: &str, len: usize) -> String {
    let kind = if mime == CLIP_PNG { "image" } else { "text" };
    format!("{kind} ({len} bytes)")
}

/// What to send from `clip`: type and bytes, or `None` when sharing is off
/// (the clipboard is not even read), nothing usable is copied or it is what
/// both computers already have.
pub fn offer(
    clip: &mut dyn Clipboard,
    synced: &Synced,
    enabled: bool,
) -> Result<Option<(&'static str, Vec<u8>)>, desktop::Error> {
    if !enabled {
        return Ok(None);
    }
    let (mime, data) = match clip.read()? {
        None => return Ok(None),
        Some(Clip::Text(t)) => (CLIP_TEXT, t.into_bytes()),
        Some(Clip::Png(p)) => (CLIP_PNG, p),
    };
    if synced.get() == Some(fingerprint(mime, &data)) {
        return Ok(None);
    }
    Ok(Some((mime, data)))
}

/// Writes content received from the other computer to `clip`. Returns its
/// description.
pub fn accept(
    clip: &mut dyn Clipboard,
    synced: &Synced,
    enabled: bool,
    mime: &str,
    data: Vec<u8>,
) -> anyhow::Result<String> {
    if !enabled {
        anyhow::bail!("clipboard sharing is off on this computer");
    }
    let print = fingerprint(mime, &data);
    let what = describe(mime, data.len());
    let content = match mime {
        CLIP_TEXT => Clip::Text(
            String::from_utf8(data).map_err(|_| anyhow::anyhow!("received text is not UTF-8"))?,
        ),
        CLIP_PNG => Clip::Png(data),
        other => anyhow::bail!("clipboard type {other} not supported"),
    };
    desktop::clipboard::check(&content)?;
    clip.write(&content)?;
    synced.set(print);
    Ok(what)
}

/// The `clipboard` setting of `flow.toml`, read at each use so
/// `boltline flow clipboard off` applies without a restart. Off when the
/// file cannot be read: nothing is shared by mistake.
fn sharing_on() -> bool {
    match flow::config::config_dir().and_then(|d| flow::config::Config::load(&d)) {
        Ok(config) => config.clipboard,
        Err(e) => {
            println!("Flow: clipboard not shared, cannot read the settings: {e}");
            false
        }
    }
}

/// After a hand-over: sends this computer's clipboard to the peer.
pub fn send_in_background(session: Session, synced: Synced) {
    std::thread::spawn(move || {
        if !sharing_on() {
            tracing::debug!("flow: clipboard sharing off, not sent");
            return;
        }
        let sent = Tools::from_env()
            .map_err(anyhow::Error::from)
            .and_then(|mut clip| Ok(offer(&mut clip, &synced, true)?))
            .and_then(|offered| {
                let Some((mime, data)) = offered else {
                    return Ok(None);
                };
                session.send_clipboard(mime, &data)?;
                synced.set(fingerprint(mime, &data));
                Ok(Some(describe(mime, data.len())))
            });
        match sent {
            Ok(Some(what)) => println!("Flow: clipboard sent: {what}."),
            Ok(None) => tracing::debug!("flow: clipboard empty or unchanged, not sent"),
            Err(e) => println!("Flow: clipboard not sent: {e:#}"),
        }
    });
}

/// Writes content received from the peer to this computer's clipboard.
pub fn write_in_background(synced: Synced, mime: String, data: Vec<u8>) {
    std::thread::spawn(move || {
        if !sharing_on() {
            println!(
                "Flow: clipboard from the other computer ignored (sharing is off on this computer)."
            );
            return;
        }
        let written = Tools::from_env()
            .map_err(anyhow::Error::from)
            .and_then(|mut clip| accept(&mut clip, &synced, true, &mime, data));
        match written {
            Ok(what) => println!("Flow: clipboard received: {what}."),
            Err(e) => println!("Flow: clipboard not written: {e:#}"),
        }
    });
}

/// Description of received content for a dry run, which writes nothing.
pub fn dry_run_note(mime: &str, len: usize) -> String {
    format!(
        "Flow: clipboard would be set: {} [dry run].",
        describe(mime, len)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        content: Option<Clip>,
        writes: Vec<Clip>,
    }

    impl Clipboard for Fake {
        fn name(&self) -> &str {
            "fake"
        }
        fn types(&mut self) -> Result<Vec<String>, desktop::Error> {
            Ok(vec![])
        }
        fn read(&mut self) -> Result<Option<Clip>, desktop::Error> {
            Ok(self.content.clone())
        }
        fn write(&mut self, clip: &Clip) -> Result<(), desktop::Error> {
            self.writes.push(clip.clone());
            self.content = Some(clip.clone());
            Ok(())
        }
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";

    #[test]
    fn offers_text_or_image_and_nothing_when_empty() {
        let synced = Synced::default();
        let mut empty = Fake::default();
        assert_eq!(offer(&mut empty, &synced, true).unwrap(), None);
        let mut text = Fake {
            content: Some(Clip::Text("hola".into())),
            ..Fake::default()
        };
        assert_eq!(
            offer(&mut text, &synced, true).unwrap(),
            Some((CLIP_TEXT, b"hola".to_vec()))
        );
        let mut image = Fake {
            content: Some(Clip::Png(PNG.to_vec())),
            ..Fake::default()
        };
        assert_eq!(
            offer(&mut image, &synced, true).unwrap(),
            Some((CLIP_PNG, PNG.to_vec()))
        );
    }

    #[test]
    fn content_received_is_written_and_not_sent_back() {
        let synced = Synced::default();
        let mut clip = Fake::default();
        assert_eq!(
            accept(&mut clip, &synced, true, CLIP_TEXT, b"hola".to_vec()).unwrap(),
            "text (4 bytes)"
        );
        assert_eq!(clip.writes, vec![Clip::Text("hola".into())]);
        // Crossing back without copying anything new: nothing to send.
        assert_eq!(offer(&mut clip, &synced, true).unwrap(), None);
        // Something new copied here: sent.
        clip.content = Some(Clip::Text("otra".into()));
        assert!(offer(&mut clip, &synced, true).unwrap().is_some());
        assert_eq!(
            accept(&mut clip, &synced, true, CLIP_PNG, PNG.to_vec()).unwrap(),
            format!("image ({} bytes)", PNG.len())
        );
        assert_eq!(clip.writes[1], Clip::Png(PNG.to_vec()));
    }

    #[test]
    fn bad_content_is_not_written() {
        let synced = Synced::default();
        let mut clip = Fake::default();
        assert!(accept(&mut clip, &synced, true, CLIP_TEXT, vec![0xff, 0xfe]).is_err());
        assert!(accept(&mut clip, &synced, true, "text/html", b"<b>".to_vec()).is_err());
        assert!(accept(&mut clip, &synced, true, CLIP_PNG, b"GIF89a".to_vec()).is_err());
        assert!(clip.writes.is_empty());
        assert_eq!(synced.get(), None);
    }

    #[test]
    fn dry_run_note_describes_without_content() {
        assert_eq!(
            dry_run_note(CLIP_TEXT, 12),
            "Flow: clipboard would be set: text (12 bytes) [dry run]."
        );
    }

    #[test]
    fn sharing_off_neither_reads_to_send_nor_writes() {
        let synced = Synced::default();
        let mut clip = Fake {
            content: Some(Clip::Text("secret".into())),
            ..Fake::default()
        };
        assert_eq!(offer(&mut clip, &synced, false).unwrap(), None);
        let refused = accept(&mut clip, &synced, false, CLIP_TEXT, b"hola".to_vec());
        assert_eq!(
            refused.unwrap_err().to_string(),
            "clipboard sharing is off on this computer"
        );
        assert!(clip.writes.is_empty());
        assert_eq!(synced.get(), None);
    }
}
