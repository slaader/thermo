//! Local GUI ⇄ collector protocol over `\\.\pipe\thermo-collector` (phase 1, version 1).
//!
//! Framing: 4-byte big-endian length, then one UTF-8 JSON object — the same framing as the share
//! protocol's FrameCodec — with a larger cap (4 MiB) because a sample carries the full process list.
//!
//! Client → server: `hello`, `subscribe {hz}` (0 = stop, 1, 2 or 4), `trace {on}` (demand for the
//! scheduler trace), `ping`. Server → client: `hello` (after the client's), `frame` (one counter
//! sample at the subscribed rate), `trace_frame` (one 250 ms attribution frame while trace demand is
//! on and the trace runs), `trace_state`, `pong`, `error`.

use serde::{Deserialize, Serialize};
use thermo_sys::model::{HostTopology, Sample, TraceFrame};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME: usize = 4 << 20;
pub const PIPE_NAME: &str = r"\\.\pipe\thermo-collector";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Hello {
        version: u32,
        client: String,
    },
    Subscribe {
        hz: u32,
    },
    Trace {
        on: bool,
    },
    Ping,
    /// Updater requests (`crate::update::proto`, Docs/UPDATES.md "Windows").
    Update {
        request: Box<crate::update::proto::UpdateRequest>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Hello {
        version: u32,
        server: String,
        server_version: String,
        pid: u32,
        /// Who the server believes is connected (from the pipe client's impersonation token).
        client_user: Option<String>,
        topology: Box<HostTopology>,
    },
    Frame {
        sample: Box<Sample>,
    },
    TraceFrame {
        frame: Box<TraceFrame>,
    },
    TraceState {
        running: bool,
        wanted: bool,
        reason: Option<String>,
    },
    Pong,
    Error {
        message: String,
    },
    /// Reply to [`ClientMessage::Update`].
    Update {
        reply: Box<crate::update::proto::UpdateResponse>,
    },
    /// To app clients: quit now, an update replaces the installation (the runner restarts the app).
    UpdateQuit {
        run_id: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum FrameError {
    TooLarge(usize),
    Json(String),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::TooLarge(n) => write!(f, "frame of {n} bytes exceeds {MAX_FRAME}"),
            FrameError::Json(e) => write!(f, "invalid JSON: {e}"),
        }
    }
}

pub fn encode<T: Serialize>(message: &T) -> Result<Vec<u8>, FrameError> {
    let body = serde_json::to_vec(message).map_err(|e| FrameError::Json(e.to_string()))?;
    if body.len() > MAX_FRAME {
        return Err(FrameError::TooLarge(body.len()));
    }
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Incremental decoder: feed bytes as they arrive, take complete messages.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Next complete message, `Ok(None)` when more bytes are needed. A frame over the cap is an error
    /// (the connection must be dropped; the decoder does not try to resynchronise).
    pub fn next_message<T: for<'de> Deserialize<'de>>(&mut self) -> Result<Option<T>, FrameError> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_be_bytes(self.buf[..4].try_into().unwrap()) as usize;
        if len > MAX_FRAME {
            return Err(FrameError::TooLarge(len));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let msg = serde_json::from_slice(&self.buf[4..4 + len])
            .map_err(|e| FrameError::Json(e.to_string()));
        self.buf.drain(..4 + len);
        msg.map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_messages_round_trip_in_pieces() {
        let msgs = vec![
            ClientMessage::Hello {
                version: 1,
                client: "test".into(),
            },
            ClientMessage::Subscribe { hz: 4 },
            ClientMessage::Trace { on: true },
            ClientMessage::Ping,
        ];
        let mut wire = Vec::new();
        for m in &msgs {
            wire.extend(encode(m).unwrap());
        }
        let mut d = Decoder::default();
        let mut got = Vec::new();
        for chunk in wire.chunks(3) {
            d.push(chunk);
            while let Some(m) = d.next_message::<ClientMessage>().unwrap() {
                got.push(m);
            }
        }
        assert_eq!(got, msgs);
    }

    #[test]
    fn json_shape_is_tagged() {
        let v: serde_json::Value =
            serde_json::from_slice(&encode(&ClientMessage::Subscribe { hz: 2 }).unwrap()[4..])
                .unwrap();
        assert_eq!(v, serde_json::json!({"type": "subscribe", "hz": 2}));
        let m: ClientMessage = serde_json::from_str(r#"{"type":"trace","on":false}"#).unwrap();
        assert_eq!(m, ClientMessage::Trace { on: false });
    }

    #[test]
    fn oversized_and_garbage_frames_are_errors() {
        let mut d = Decoder::default();
        d.push(&((MAX_FRAME as u32) + 1).to_be_bytes());
        assert!(matches!(
            d.next_message::<ClientMessage>(),
            Err(FrameError::TooLarge(_))
        ));
        let mut d = Decoder::default();
        d.push(&3u32.to_be_bytes());
        d.push(b"{x}");
        assert!(matches!(
            d.next_message::<ClientMessage>(),
            Err(FrameError::Json(_))
        ));
    }
}
