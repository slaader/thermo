//! Client side of `\\.\pipe\thermo-collector` for the app (and the CLI): opens the pipe the only
//! permitted way ([`PipeConn::open`]: FILE_GENERIC_READ | FILE_WRITE_DATA, SQOS identification, owner
//! must be SYSTEM or Administrators), says `hello`, and then reads server messages with a timeout
//! while the same thread sends `subscribe` / `trace` / `ping` when it needs to.
//!
//! ```no_run
//! # use thermo_service::win::client::CollectorClient;
//! # use thermo_service::protocol::{ClientMessage, ServerMessage};
//! let (mut c, hello) = CollectorClient::connect(None, "thermo-app", 2000).unwrap();
//! c.send(&ClientMessage::Subscribe { hz: 4 }).unwrap();
//! while let Ok(next) = c.recv(250) {
//!     if let Some(ServerMessage::Frame { sample }) = next { /* … */ }
//! }
//! ```

use super::pipe::{IoError, PipeConn};
use crate::protocol::{encode, ClientMessage, Decoder, ServerMessage, PIPE_NAME, PROTOCOL_VERSION};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::System::Threading::WaitForSingleObject;

const WRITE_TIMEOUT_MS: u32 = 5000;

/// The server's `hello` (protocol version, server build, its pid, who it thinks we are, topology).
pub struct Hello {
    pub version: u32,
    pub server_version: String,
    pub pid: u32,
    pub client_user: Option<String>,
    pub topology: thermo_sys::model::HostTopology,
}

pub struct CollectorClient {
    conn: PipeConn,
    decoder: Decoder,
    queue: VecDeque<ServerMessage>,
}

impl CollectorClient {
    /// Opens the pipe (`None` = the default name), sends `hello` and waits up to `timeout_ms` for the
    /// server's `hello`. An error string says why (no service, refused squatter, protocol).
    pub fn connect(
        pipe: Option<&str>,
        client: &str,
        timeout_ms: u64,
    ) -> Result<(CollectorClient, Hello), String> {
        let conn = PipeConn::open(pipe.unwrap_or(PIPE_NAME))?;
        let mut c = CollectorClient {
            conn,
            decoder: Decoder::default(),
            queue: VecDeque::new(),
        };
        c.send(&ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            client: client.into(),
        })
        .map_err(|e| format!("hello: {e}"))?;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("the collector did not answer hello".into());
            }
            match c.recv(left.as_millis().max(1) as u32) {
                Ok(Some(ServerMessage::Hello {
                    version,
                    server_version,
                    pid,
                    client_user,
                    topology,
                    ..
                })) => {
                    if version != PROTOCOL_VERSION {
                        return Err(format!(
                            "collector speaks protocol {version}, this app {PROTOCOL_VERSION}"
                        ));
                    }
                    return Ok((
                        c,
                        Hello {
                            version,
                            server_version,
                            pid,
                            client_user,
                            topology: *topology,
                        },
                    ));
                }
                Ok(Some(ServerMessage::Error { message })) => return Err(message),
                Ok(_) => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    pub fn send(&mut self, m: &ClientMessage) -> Result<(), IoError> {
        let bytes = encode(m).map_err(|e| IoError::Os(e.to_string()))?;
        self.conn.write_all(&Arc::new(bytes), WRITE_TIMEOUT_MS)
    }

    /// The next server message, waiting at most `timeout_ms`; `Ok(None)` = nothing arrived. An error
    /// means the connection is over (closed, protocol error) and must be dropped.
    pub fn recv(&mut self, timeout_ms: u32) -> Result<Option<ServerMessage>, IoError> {
        if let Some(m) = self.queue.pop_front() {
            return Ok(Some(m));
        }
        self.conn.start_read()?;
        if unsafe { WaitForSingleObject(self.conn.read_event(), timeout_ms) } != WAIT_OBJECT_0 {
            return Ok(None);
        }
        let data = self.conn.finish_read()?.to_vec();
        self.decoder.push(&data);
        loop {
            match self.decoder.next_message::<ServerMessage>() {
                Ok(Some(m)) => self.queue.push_back(m),
                Ok(None) => break,
                Err(e) => return Err(IoError::Os(e.to_string())),
            }
        }
        Ok(self.queue.pop_front())
    }
}
