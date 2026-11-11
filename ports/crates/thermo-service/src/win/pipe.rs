//! Overlapped named-pipe I/O shared by the server and the example client. Overlapped handles let one
//! thread wait for "client sent something" and "there is something to send" at the same time
//! (synchronous pipe handles serialise reads and writes on the file object and would deadlock).

use thermo_sys::windows::util::{wide, OwnedHandle};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

pub const READ_CHUNK: usize = 64 * 1024;
/// FILE_GENERIC_READ | FILE_WRITE_DATA (= `security::USER_PIPE_RIGHTS`).
pub const CLIENT_ACCESS: u32 = 0x0012_0089 | 0x0000_0002;

pub fn event(manual_reset: bool) -> Result<OwnedHandle, String> {
    unsafe {
        CreateEventW(None, manual_reset, false, PCWSTR::null())
            .map(OwnedHandle)
            .map_err(|e| format!("CreateEvent: {e}"))
    }
}

pub struct PipeConn {
    pub handle: OwnedHandle,
    pub read_event: OwnedHandle,
    write_event: OwnedHandle,
    read_ov: Box<OVERLAPPED>,
    write_ov: Box<OVERLAPPED>,
    buf: Box<[u8]>,
    reading: bool,
}

// SAFETY: the connection is owned by exactly one thread at a time.
unsafe impl Send for PipeConn {}

#[derive(Debug)]
pub enum IoError {
    Closed,
    Timeout,
    Os(String),
}

impl std::fmt::Display for IoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IoError::Closed => write!(f, "pipe closed"),
            IoError::Timeout => write!(f, "pipe write timed out"),
            IoError::Os(e) => write!(f, "{e}"),
        }
    }
}

fn classify(e: windows::core::Error) -> IoError {
    if e.code() == ERROR_BROKEN_PIPE.to_hresult()
        || e.code().0 as u32 == 0x800700E8
        || e.code().0 as u32 == 0x800700E9
    {
        IoError::Closed
    } else {
        IoError::Os(e.to_string())
    }
}

impl PipeConn {
    pub fn new(handle: OwnedHandle) -> Result<Self, String> {
        let read_event = event(true)?;
        let write_event = event(true)?;
        let mut read_ov = Box::new(OVERLAPPED::default());
        read_ov.hEvent = read_event.raw();
        let mut write_ov = Box::new(OVERLAPPED::default());
        write_ov.hEvent = write_event.raw();
        Ok(PipeConn {
            handle,
            read_event,
            write_event,
            read_ov,
            write_ov,
            buf: vec![0u8; READ_CHUNK].into_boxed_slice(),
            reading: false,
        })
    }

    /// Client side: opens an existing pipe for overlapped read/write. Requests exactly
    /// FILE_GENERIC_READ | FILE_WRITE_DATA — the server grants the user nothing more (GENERIC_WRITE
    /// would include FILE_CREATE_PIPE_INSTANCE and be refused). Every client must open it this way.
    pub fn open(name: &str) -> Result<Self, String> {
        let w = wide(name);
        let h = unsafe {
            CreateFileW(
                PCWSTR(w.as_ptr()),
                CLIENT_ACCESS,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )
        }
        .map_err(|e| format!("open {name}: {e}"))?;
        PipeConn::new(OwnedHandle(h))
    }

    /// Starts an asynchronous read if none is pending; completion signals `read_event`.
    pub fn start_read(&mut self) -> Result<(), IoError> {
        if self.reading {
            return Ok(());
        }
        let r = unsafe {
            ReadFile(
                self.handle.raw(),
                Some(&mut self.buf[..]),
                None,
                Some(&mut *self.read_ov),
            )
        };
        match r {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {}
            Err(e) => return Err(classify(e)),
        }
        self.reading = true;
        Ok(())
    }

    /// Collects a completed read (call after `read_event` is signalled).
    pub fn finish_read(&mut self) -> Result<&[u8], IoError> {
        let mut n = 0u32;
        let r = unsafe { GetOverlappedResult(self.handle.raw(), &*self.read_ov, &mut n, false) };
        self.reading = false;
        r.map_err(classify)?;
        if n == 0 {
            return Err(IoError::Closed);
        }
        Ok(&self.buf[..n as usize])
    }

    /// Writes everything or fails; a reader that does not drain within `timeout_ms` is dropped.
    pub fn write_all(&mut self, mut data: &[u8], timeout_ms: u32) -> Result<(), IoError> {
        while !data.is_empty() {
            let r = unsafe {
                WriteFile(
                    self.handle.raw(),
                    Some(data),
                    None,
                    Some(&mut *self.write_ov),
                )
            };
            match r {
                Ok(()) => {}
                Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {}
                Err(e) => return Err(classify(e)),
            }
            let w = unsafe { WaitForSingleObject(self.write_event.raw(), timeout_ms) };
            if w == WAIT_TIMEOUT {
                unsafe {
                    let _ = CancelIoEx(self.handle.raw(), Some(&*self.write_ov));
                }
                return Err(IoError::Timeout);
            }
            if w != WAIT_OBJECT_0 {
                return Err(IoError::Os("wait failed".into()));
            }
            let mut n = 0u32;
            unsafe { GetOverlappedResult(self.handle.raw(), &*self.write_ov, &mut n, false) }
                .map_err(classify)?;
            data = &data[n as usize..];
        }
        Ok(())
    }

    pub fn raw(&self) -> HANDLE {
        self.handle.raw()
    }
}

impl Drop for PipeConn {
    fn drop(&mut self) {
        if self.reading {
            unsafe {
                let _ = CancelIoEx(self.handle.raw(), Some(&*self.read_ov));
                let mut n = 0u32;
                let _ = GetOverlappedResult(self.handle.raw(), &*self.read_ov, &mut n, true);
            }
        }
    }
}
