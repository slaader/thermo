//! `FrameCodec`, `SequenceGuard` and `ClockReference` from `Sources/ThermoCore/Models.swift`.

use crate::util::is_uuid;
use crate::WireError;

/// 4-byte big-endian length + JSON payload.
#[derive(Debug, Default, Clone)]
pub struct FrameCodec {
    buffer: Vec<u8>,
}

impl FrameCodec {
    /// Largest payload either side accepts (1 MiB). The server reads requests with 16 KiB.
    pub const MAX_FRAME: usize = 1_048_576;
    /// Largest chunk `append` accepts at once.
    pub const MAX_CHUNK: usize = 65_536;

    pub fn new() -> Self {
        Self::default()
    }

    /// Frames one payload. Empty or over 1 MiB → `Oversized`.
    pub fn packet(data: &[u8]) -> Result<Vec<u8>, WireError> {
        if data.is_empty() || data.len() > Self::MAX_FRAME {
            return Err(WireError::Oversized);
        }
        let mut out = Vec::with_capacity(data.len() + 4);
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(data);
        Ok(out)
    }

    /// Appends received bytes and returns every complete payload. Same limits as Swift: a chunk over
    /// 64 KiB, a buffer that would exceed `max_length + 65540`, or a length of 0 or over `max_length`
    /// is `Oversized` (the connection must then be dropped).
    pub fn append(&mut self, data: &[u8], max_length: usize) -> Result<Vec<Vec<u8>>, WireError> {
        if data.len() > Self::MAX_CHUNK || self.buffer.len() + data.len() > max_length + 65_540 {
            return Err(WireError::Oversized);
        }
        self.buffer.extend_from_slice(data);
        let mut result = vec![];
        let mut start = 0;
        while self.buffer.len() - start >= 4 {
            let b = &self.buffer[start..start + 4];
            let n = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
            if n == 0 || n > max_length {
                return Err(WireError::Oversized);
            }
            if self.buffer.len() - start < n + 4 {
                break;
            }
            result.push(self.buffer[start + 4..start + 4 + n].to_vec());
            start += n + 4;
        }
        self.buffer.drain(..start);
        Ok(result)
    }

    /// Bytes buffered but not yet returned.
    pub fn buffered(&self) -> usize {
        self.buffer.len()
    }
}

/// Rejects a replayed or reordered snapshot within one source session.
#[derive(Debug, Default, Clone)]
pub struct SequenceGuard {
    session: String,
    sequence: Option<u64>,
}

impl SequenceGuard {
    pub fn new() -> Self {
        Self::default()
    }
    /// Returns true when the session changed.
    pub fn accept(&mut self, session: &str, sequence: u64) -> Result<bool, WireError> {
        if !is_uuid(session) {
            return Err(WireError::Invalid);
        }
        let changed = session != self.session;
        if !changed {
            if let Some(old) = self.sequence {
                if sequence <= old {
                    return Err(WireError::Replay);
                }
            }
        }
        self.session = session.into();
        self.sequence = Some(sequence);
        Ok(changed)
    }
}

/// Maps the remote continuous clock to the local one from one ping round trip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockReference {
    pub local_midpoint: f64,
    pub remote_time: f64,
}

impl ClockReference {
    pub fn new(sent: f64, received: f64, remote: f64) -> Self {
        ClockReference {
            local_midpoint: sent + (received - sent) / 2.0,
            remote_time: remote,
        }
    }
    /// Age of a remote sample in seconds (never negative).
    pub fn age(&self, sample_remote: f64, now: f64) -> f64 {
        ((now - self.local_midpoint) - (sample_remote - self.remote_time)).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codec() {
        let mut c = FrameCodec::new();
        let p = FrameCodec::packet(b"{\"a\":1}").unwrap();
        assert_eq!(&p[..4], &[0, 0, 0, 7]);
        let mut both = p.clone();
        both.extend_from_slice(&p);
        assert_eq!(
            c.append(&both[..13], 1024).unwrap(),
            vec![b"{\"a\":1}".to_vec()]
        );
        assert_eq!(
            c.append(&both[13..], 1024).unwrap(),
            vec![b"{\"a\":1}".to_vec()]
        );
        assert_eq!(c.buffered(), 0);
        assert_eq!(FrameCodec::packet(b""), Err(WireError::Oversized));
        assert_eq!(
            FrameCodec::packet(&vec![b'x'; FrameCodec::MAX_FRAME + 1]),
            Err(WireError::Oversized)
        );
        assert!(FrameCodec::packet(&vec![b'x'; FrameCodec::MAX_FRAME]).is_ok());
        // length 0
        assert_eq!(
            FrameCodec::new().append(&[0, 0, 0, 0], 1024),
            Err(WireError::Oversized)
        );
        // length over the limit
        assert_eq!(
            FrameCodec::new().append(&[0, 0, 0x40, 1], 16384),
            Err(WireError::Oversized)
        );
        assert!(FrameCodec::new()
            .append(&[0, 0, 0x40, 0], 16384)
            .unwrap()
            .is_empty());
        // chunk too large
        assert_eq!(
            FrameCodec::new().append(&vec![0; 65_537], FrameCodec::MAX_FRAME),
            Err(WireError::Oversized)
        );
    }
    #[test]
    fn buffer_cap() {
        // A slow drip of a frame at the limit is fine; going beyond max+65540 is not.
        let mut c = FrameCodec::new();
        let mut header = (16384u32).to_be_bytes().to_vec();
        header.extend(vec![b'x'; 16000]);
        assert!(c.append(&header, 16384).unwrap().is_empty());
        let mut c = FrameCodec::new();
        c.buffer = vec![0, 0, 0x40, 0];
        c.buffer.extend(vec![0; 16384 + 65_536 - 4]);
        assert_eq!(c.append(&[0; 5], 16384), Err(WireError::Oversized));
    }
    #[test]
    fn sequence() {
        let s = "6F9619FF-8B86-D011-B42D-00CF4FC964FF";
        let t = "7F9619FF-8B86-D011-B42D-00CF4FC964FF";
        let mut g = SequenceGuard::new();
        assert_eq!(g.accept(s, 5), Ok(true));
        assert_eq!(g.accept(s, 6), Ok(false));
        assert_eq!(g.accept(s, 6), Err(WireError::Replay));
        assert_eq!(g.accept(t, 1), Ok(true));
        assert_eq!(g.accept("x", 1), Err(WireError::Invalid));
    }
    #[test]
    fn clock() {
        let c = ClockReference::new(10.0, 10.2, 500.0);
        assert!((c.local_midpoint - 10.1).abs() < 1e-9);
        assert!((c.age(500.0, 11.1) - 1.0).abs() < 1e-9);
        assert_eq!(c.age(600.0, 11.0), 0.0);
    }
}
