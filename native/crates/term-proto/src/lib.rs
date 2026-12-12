//! The wire format between Relay's UI and relay-term-host, the process that
//! owns terminal sessions so they outlive the UI.
//!
//! A frame is a 4-byte big-endian length, a kind byte, then the payload.
//! Control messages are JSON; terminal bytes go raw, prefixed with the
//! session ID, so output never pays for JSON or base64.

use std::io::{self, Read, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Bumped when either side would misread the other. The UI restarts a host
/// that answers with a different version (its sessions end).
/// 2: Info.cwd, SetLayout / Layout.
pub const VERSION: u32 = 2;

/// Larger frames are refused, so a bad peer can't make the other side
/// allocate without limit.
pub const MAX_FRAME: usize = 8 << 20;

/// Session IDs are 12 hex characters.
pub const ID_LEN: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    /// JSON: `ToHost` or `ToUi`.
    Control = 0,
    /// Host → UI: shell output for a session.
    Output = 1,
    /// UI → host: input for a session.
    Input = 2,
    /// Host → UI: bytes that redraw a session's screen and scrollback from a
    /// reset terminal; output follows with nothing lost or repeated.
    Snapshot = 3,
}

impl Kind {
    fn from_u8(b: u8) -> Option<Kind> {
        Some(match b {
            0 => Kind::Control,
            1 => Kind::Output,
            2 => Kind::Input,
            3 => Kind::Snapshot,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Control(Vec<u8>),
    Output { id: String, data: Vec<u8> },
    Input { id: String, data: Vec<u8> },
    Snapshot { id: String, data: Vec<u8> },
}

impl Frame {
    pub fn control<T: Serialize>(msg: &T) -> Frame {
        Frame::Control(serde_json::to_vec(msg).expect("control messages serialize"))
    }

    pub fn write_to(&self, w: &mut impl Write) -> io::Result<()> {
        let (kind, id, data): (Kind, &str, &[u8]) = match self {
            Frame::Control(d) => (Kind::Control, "", d),
            Frame::Output { id, data } => (Kind::Output, id, data),
            Frame::Input { id, data } => (Kind::Input, id, data),
            Frame::Snapshot { id, data } => (Kind::Snapshot, id, data),
        };
        if kind != Kind::Control && id.len() != ID_LEN {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad session id"));
        }
        let len = 1 + id.len() + data.len();
        if len > MAX_FRAME {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame too large"));
        }
        let mut buf = Vec::with_capacity(4 + len);
        buf.extend_from_slice(&(len as u32).to_be_bytes());
        buf.push(kind as u8);
        buf.extend_from_slice(id.as_bytes());
        buf.extend_from_slice(data);
        w.write_all(&buf)
    }

    /// Reads one frame; `Ok(None)` at a clean end of stream.
    pub fn read_from(r: &mut impl Read) -> io::Result<Option<Frame>> {
        let mut len = [0u8; 4];
        match r.read_exact(&mut len) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e),
        }
        let len = u32::from_be_bytes(len) as usize;
        if len == 0 || len > MAX_FRAME {
            return Err(bad("bad frame length"));
        }
        let mut buf = vec![0u8; len];
        r.read_exact(&mut buf)?;
        let kind = Kind::from_u8(buf[0]).ok_or_else(|| bad("unknown frame kind"))?;
        if kind == Kind::Control {
            buf.remove(0);
            return Ok(Some(Frame::Control(buf)));
        }
        if buf.len() < 1 + ID_LEN {
            return Err(bad("short frame"));
        }
        let id = std::str::from_utf8(&buf[1..1 + ID_LEN]).map_err(|_| bad("bad session id"))?.to_string();
        if !valid_id(&id) {
            return Err(bad("bad session id"));
        }
        let data = buf[1 + ID_LEN..].to_vec();
        Ok(Some(match kind {
            Kind::Output => Frame::Output { id, data },
            Kind::Input => Frame::Input { id, data },
            Kind::Snapshot => Frame::Snapshot { id, data },
            Kind::Control => unreachable!(),
        }))
    }
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

pub fn valid_id(id: &str) -> bool {
    id.len() == ID_LEN && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// What a new session starts with. Empty fields pick defaults.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Options {
    pub name: String,
    pub shell: String,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// The shell is in the foreground.
    Idle,
    /// Another process is in the foreground.
    Running,
    /// The shell has exited.
    Exited,
}

/// A session, as the sessions list shows it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub id: String,
    pub name: String,
    pub shell: String,
    pub title: String,
    /// The foreground process; empty when unknown.
    pub process: String,
    /// The shell's working directory; empty when unknown.
    #[serde(default)]
    pub cwd: String,
    pub status: Status,
    pub exit_code: Option<i32>,
    /// What ended the shell when it didn't exit by itself (a crash, a kill),
    /// as the OS words it: "Segmentation fault: 11".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    pub cols: u16,
    pub rows: u16,
    /// Seconds since the Unix epoch.
    pub created: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ToHost {
    /// First message on every connection.
    Hello { version: u32 },
    Create { req: u64, options: Options },
    /// Sends a Snapshot, then Output as it comes, until Detach.
    Attach { id: String },
    Detach { id: String },
    Resize { id: String, cols: u16, rows: u16 },
    Rename { id: String, name: String },
    /// Hangs up the shell.
    Kill { id: String },
    /// Ends every session and the host (the user quit Relay).
    Shutdown,
    /// The UI's own arrangement of sessions (tabs, splits), kept in memory
    /// only and handed back on the next Hello, so it survives a UI crash.
    /// The host doesn't read it.
    SetLayout { layout: serde_json::Value },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ToUi {
    Hello { version: u32, pid: u32 },
    Created { req: u64, info: Info },
    /// Every session; sent after Hello and whenever one changes.
    Sessions { sessions: Vec<Info> },
    /// The last SetLayout, sent after Hello when there is one.
    Layout { layout: serde_json::Value },
    Error { req: Option<u64>, message: String },
}

/// Where the host listens: a 0700 directory of its own under Relay's app
/// folder (Go's config.AppDir), or $XDG_RUNTIME_DIR on Linux.
/// `RELAY_TERM_DIR` overrides it (tests, a second dev copy).
pub fn socket_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RELAY_TERM_DIR") {
        return d.into();
    }
    #[cfg(target_os = "linux")]
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(d).join("relay-term");
    }
    dirs::config_dir().unwrap_or_else(|| ".".into()).join("relay").join("term")
}

pub fn socket_path() -> PathBuf {
    socket_dir().join("host.sock")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let frames = [
            Frame::control(&ToHost::Hello { version: VERSION }),
            Frame::Output { id: "0123456789ab".into(), data: b"\x1b[31mhi\r\n".to_vec() },
            Frame::Input { id: "0123456789ab".into(), data: vec![] },
            Frame::Snapshot { id: "abcdefabcdef".into(), data: vec![0; 1000] },
        ];
        let mut buf = vec![];
        for f in &frames {
            f.write_to(&mut buf).unwrap();
        }
        let mut r = &buf[..];
        for f in &frames {
            assert_eq!(&Frame::read_from(&mut r).unwrap().unwrap(), f);
        }
        assert_eq!(Frame::read_from(&mut r).unwrap(), None);
    }

    #[test]
    fn bad_frames_are_refused() {
        // A bad ID can't be written…
        assert!(Frame::Output { id: "x".into(), data: vec![] }.write_to(&mut vec![]).is_err());
        // …or read.
        let mut buf = vec![];
        buf.extend_from_slice(&13u32.to_be_bytes());
        buf.push(Kind::Output as u8);
        buf.extend_from_slice(b"../../etc/pw");
        assert!(Frame::read_from(&mut &buf[..]).is_err());
        // Oversized and unknown frames.
        let huge = ((MAX_FRAME + 1) as u32).to_be_bytes();
        assert!(Frame::read_from(&mut &huge[..]).is_err());
        assert!(Frame::read_from(&mut &[0, 0, 0, 1, 9][..]).is_err());
    }

    #[test]
    fn messages_are_tagged_json() {
        let v = serde_json::to_value(ToHost::Resize { id: "0123456789ab".into(), cols: 80, rows: 24 }).unwrap();
        assert_eq!(v, serde_json::json!({"type": "resize", "id": "0123456789ab", "cols": 80, "rows": 24}));
    }
}
