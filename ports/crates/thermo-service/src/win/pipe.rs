//! Overlapped named-pipe I/O shared by the server and the example client. Overlapped handles let one
//! thread wait for "client sent something" and "there is something to send" at the same time
//! (synchronous pipe handles serialise reads and writes on the file object and would deadlock).
//!
//! Lifetime rule (review phase 1, finding 2): a buffer, `OVERLAPPED` or event used by an issued
//! operation is released or reused only after that operation's completion was observed — a timeout
//! cancels **and drains** ([`crate::overlapped::await_completion`]). If completion can ever not be
//! confirmed, the connection is poisoned and leaks those allocations instead of freeing them.
//!
//! Endpoint rule (review phase 1, finding 1): clients open with SQOS *identification* and refuse a
//! pipe whose owner is not SYSTEM or Administrators ([`crate::endpoint`]).

use super::security::sid_to_string;
use crate::endpoint::trusted_pipe_owner;
pub use crate::overlapped::IoError;
use crate::overlapped::{await_completion, Completion, PendingOp, Wait};
use std::mem::ManuallyDrop;
use std::sync::Arc;
use thermo_sys::windows::util::{wide, OwnedHandle};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    LocalFree, ERROR_BROKEN_PIPE, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, HANDLE, HLOCAL,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OVERLAPPED,
    FILE_SHARE_NONE, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

pub const READ_CHUNK: usize = 64 * 1024;
/// FILE_GENERIC_READ | FILE_WRITE_DATA (= `security::USER_PIPE_RIGHTS`).
pub const CLIENT_ACCESS: u32 = 0x0012_0089 | 0x0000_0002;
/// Overlapped, and the server may only *identify* the client, never impersonate it.
pub const CLIENT_FLAGS: FILE_FLAGS_AND_ATTRIBUTES = FILE_FLAGS_AND_ATTRIBUTES(
    FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0,
);
const STATUS_PENDING: usize = 0x103;

pub fn event(manual_reset: bool) -> Result<OwnedHandle, String> {
    unsafe {
        CreateEventW(None, manual_reset, false, PCWSTR::null())
            .map(OwnedHandle)
            .map_err(|e| format!("CreateEvent: {e}"))
    }
}

/// An issued overlapped operation on `handle` (see [`crate::overlapped`]).
pub struct WinOp {
    pub handle: HANDLE,
    pub ov: *mut OVERLAPPED,
    pub event: HANDLE,
}

impl WinOp {
    /// True once the kernel no longer owns `ov` (`HasOverlappedIoCompleted`).
    pub fn completed(ov: &OVERLAPPED) -> bool {
        // Volatile: the kernel writes `Internal` behind the compiler's back.
        unsafe { std::ptr::read_volatile(&ov.Internal) != STATUS_PENDING }
    }
}

impl PendingOp for WinOp {
    fn wait(&mut self, ms: u32) -> Wait {
        match unsafe { WaitForSingleObject(self.event, ms) } {
            WAIT_OBJECT_0 => Wait::Signalled,
            WAIT_TIMEOUT => Wait::TimedOut,
            _ => Wait::Failed,
        }
    }
    fn cancel(&mut self) {
        unsafe {
            let _ = CancelIoEx(self.handle, Some(self.ov));
        }
    }
    fn result(&mut self, block: bool) -> Option<Result<u32, IoError>> {
        let mut n = 0u32;
        let r = unsafe { GetOverlappedResult(self.handle, self.ov, &mut n, block) };
        if !WinOp::completed(unsafe { &*self.ov }) {
            return None;
        }
        Some(r.map(|()| n).map_err(classify))
    }
}

/// Everything an issued operation may reference. Dropped only when no operation is outstanding.
struct IoState {
    read_event: OwnedHandle,
    write_event: OwnedHandle,
    read_ov: Box<OVERLAPPED>,
    write_ov: Box<OVERLAPPED>,
    buf: Box<[u8]>,
    /// Keeps the bytes of an issued write alive until its completion is observed.
    write_hold: Option<Arc<Vec<u8>>>,
}

pub struct PipeConn {
    pub handle: OwnedHandle,
    io: ManuallyDrop<IoState>,
    reading: bool,
    /// An operation's completion could not be confirmed: never free `io`, refuse further I/O.
    poisoned: bool,
}

// SAFETY: the connection is owned by exactly one thread at a time.
unsafe impl Send for PipeConn {}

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

/// Owner SID of a kernel object handle (needs READ_CONTROL, part of FILE_GENERIC_READ).
pub fn handle_owner_sid(h: HANDLE) -> Result<String, String> {
    unsafe {
        let mut owner = PSID::default();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let r = GetSecurityInfo(
            h,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut sd),
        );
        if r.0 != 0 {
            return Err(format!("GetSecurityInfo: error {}", r.0));
        }
        let sid = sid_to_string(owner);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        sid.ok_or_else(|| "owner SID conversion failed".into())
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
            io: ManuallyDrop::new(IoState {
                read_event,
                write_event,
                read_ov,
                write_ov,
                buf: vec![0u8; READ_CHUNK].into_boxed_slice(),
                write_hold: None,
            }),
            reading: false,
            poisoned: false,
        })
    }

    /// Client side: opens an existing pipe for overlapped read/write and authenticates the server.
    /// Requests exactly FILE_GENERIC_READ | FILE_WRITE_DATA — the server grants the user nothing more
    /// (GENERIC_WRITE would include FILE_CREATE_PIPE_INSTANCE and be refused) — with SQOS
    /// identification, and refuses a pipe not owned by SYSTEM or Administrators (a squatter).
    /// Every client must open it this way.
    pub fn open(name: &str) -> Result<Self, String> {
        let w = wide(name);
        let h = unsafe {
            CreateFileW(
                PCWSTR(w.as_ptr()),
                CLIENT_ACCESS,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                CLIENT_FLAGS,
                None,
            )
        }
        .map_err(|e| match e.code().0 as u32 {
            // The pipe exists but its DACL refuses this token: not in `Thermo Users` (yet).
            0x8007_0005 => crate::endpoint::denied_message(name),
            0x8007_0002 => format!("open {name}: no collector is running (service ThermoCollector stopped or not installed)"),
            _ => format!("open {name}: {e}"),
        })?;
        let h = OwnedHandle(h);
        let owner = handle_owner_sid(h.raw()).map_err(|e| format!("open {name}: {e}"))?;
        if !trusted_pipe_owner(&owner) {
            return Err(format!(
                "refusing {name}: the pipe is owned by {owner}, not SYSTEM or Administrators \
                 (not the Thermo collector — another process created this name)"
            ));
        }
        PipeConn::new(h)
    }

    pub fn read_event(&self) -> HANDLE {
        self.io.read_event.raw()
    }

    /// Starts an asynchronous read if none is pending; completion signals `read_event`.
    pub fn start_read(&mut self) -> Result<(), IoError> {
        if self.poisoned {
            return Err(IoError::Os(
                "connection unusable after an undrained I/O".into(),
            ));
        }
        if self.reading {
            return Ok(());
        }
        let io = &mut *self.io;
        let r = unsafe {
            ReadFile(
                self.handle.raw(),
                Some(&mut io.buf[..]),
                None,
                Some(&mut *io.read_ov),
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
        let r = unsafe { GetOverlappedResult(self.handle.raw(), &*self.io.read_ov, &mut n, false) };
        if let Err(e) = &r {
            if e.code() == ERROR_IO_INCOMPLETE.to_hresult() {
                // Still pending: the read keeps its buffer; Drop will cancel and drain it.
                return Err(IoError::Os("read not complete".into()));
            }
        }
        self.reading = false;
        r.map_err(classify)?;
        if n == 0 {
            return Err(IoError::Closed);
        }
        Ok(&self.io.buf[..n as usize])
    }

    /// Writes everything or fails; a reader that does not drain within `timeout_ms` is dropped.
    /// Returns only after the issued write completed (or was cancelled *and* drained), so the
    /// caller may drop `data` and the connection immediately afterwards.
    pub fn write_all(&mut self, data: &Arc<Vec<u8>>, timeout_ms: u32) -> Result<(), IoError> {
        if self.poisoned {
            return Err(IoError::Os(
                "connection unusable after an undrained I/O".into(),
            ));
        }
        let mut off = 0usize;
        while off < data.len() {
            let io = &mut *self.io;
            io.write_hold = Some(data.clone());
            let r = unsafe {
                WriteFile(
                    self.handle.raw(),
                    Some(&data[off..]),
                    None,
                    Some(&mut *io.write_ov),
                )
            };
            match r {
                Ok(()) => {}
                Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {}
                Err(e) => {
                    // Not issued: nothing references the buffer.
                    io.write_hold = None;
                    return Err(classify(e));
                }
            }
            let mut op = WinOp {
                handle: self.handle.raw(),
                ov: &mut *io.write_ov,
                event: io.write_event.raw(),
            };
            let done = await_completion(&mut op, Some(timeout_ms), timeout_ms, || false);
            if done == Completion::Unconfirmed {
                self.poisoned = true; // keeps write_hold and the OVERLAPPED forever
                return Err(IoError::Os("write could not be drained".into()));
            }
            io.write_hold = None;
            match done {
                Completion::Done(Ok(0)) => return Err(IoError::Closed),
                Completion::Done(Ok(n)) => off += n as usize,
                Completion::Done(Err(e)) => return Err(e),
                Completion::TimedOut | Completion::Aborted => return Err(IoError::Timeout),
                Completion::Unconfirmed => unreachable!(),
            }
        }
        Ok(())
    }

    pub fn raw(&self) -> HANDLE {
        self.handle.raw()
    }

    /// Test hook: no issued operation still owns this connection's buffers.
    pub fn idle(&self) -> bool {
        !self.reading
            && self.io.write_hold.is_none()
            && WinOp::completed(&self.io.write_ov)
            && WinOp::completed(&self.io.read_ov)
    }
}

impl Drop for PipeConn {
    fn drop(&mut self) {
        if self.reading && !self.poisoned {
            let io = &mut *self.io;
            let mut op = WinOp {
                handle: self.handle.raw(),
                ov: &mut *io.read_ov,
                event: io.read_event.raw(),
            };
            op.cancel();
            if op.result(true).is_none() {
                self.poisoned = true;
            }
        }
        if !self.poisoned {
            // SAFETY: no operation references `io` any more; it is never used after this.
            unsafe { ManuallyDrop::drop(&mut self.io) };
        }
        // Poisoned: `io` (OVERLAPPEDs, events, buffers) is deliberately leaked.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::security::current_user_sid;
    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{
        GetTokenInformation, RevertToSelf, SecurityIdentification, TokenImpersonationLevel,
        SECURITY_ATTRIBUTES, SECURITY_IMPERSONATION_LEVEL, TOKEN_QUERY,
    };
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_SHARE_READ, PIPE_ACCESS_DUPLEX,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, ImpersonateNamedPipeClient, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

    struct Sd(PSECURITY_DESCRIPTOR);
    impl Drop for Sd {
        fn drop(&mut self) {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0 .0)));
            }
        }
    }

    fn sd(sddl: &str) -> Sd {
        let w = wide(sddl);
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(w.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
            .unwrap();
        }
        Sd(sd)
    }

    /// A pipe server instance with an explicit security descriptor (owner included). `None` when
    /// the owner cannot be assigned (not elevated).
    fn server(name: &str, sddl: &str, overlapped: bool, out_buf: u32) -> Option<OwnedHandle> {
        let d = sd(sddl);
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: d.0 .0,
            bInheritHandle: false.into(),
        };
        let w = wide(name);
        let mut mode = PIPE_ACCESS_DUPLEX;
        if overlapped {
            mode |= FILE_FLAG_OVERLAPPED;
        }
        let h = unsafe {
            CreateNamedPipeW(
                PCWSTR(w.as_ptr()),
                mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                out_buf,
                out_buf,
                0,
                Some(&sa),
            )
        };
        if h.is_invalid() {
            eprintln!("skipped: CreateNamedPipe({sddl}): {:?}", unsafe {
                GetLastError()
            });
            return None;
        }
        Some(OwnedHandle(h))
    }

    fn name(tag: &str) -> String {
        format!(r"\\.\pipe\thermo-test-{tag}-{}", std::process::id())
    }

    fn me() -> String {
        current_user_sid().unwrap()
    }

    /// Finding 1: whoever serves the pipe gets an identification-level token only — it can see who
    /// the client is but cannot act as the client.
    #[test]
    fn client_grants_the_server_identification_only() {
        let n = name("sqos");
        let Some(srv) = server(
            &n,
            &format!("O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{})", me()),
            false,
            4096,
        ) else {
            return;
        };
        let raw = srv.raw().0 as usize;
        let t = std::thread::spawn(move || unsafe {
            let h = HANDLE(raw as *mut _);
            let _ = ConnectNamedPipe(h, None);
            let mut b = [0u8; 16];
            let mut n = 0u32;
            ReadFile(h, Some(&mut b), Some(&mut n), None).unwrap();
            ImpersonateNamedPipeClient(h).unwrap();
            let mut tok = HANDLE::default();
            OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut tok).unwrap();
            let tok = OwnedHandle(tok);
            let mut level = SECURITY_IMPERSONATION_LEVEL::default();
            let mut len = 0u32;
            GetTokenInformation(
                tok.raw(),
                TokenImpersonationLevel,
                Some(&mut level as *mut _ as *mut _),
                std::mem::size_of::<SECURITY_IMPERSONATION_LEVEL>() as u32,
                &mut len,
            )
            .unwrap();
            // A protected operation as the client must fail.
            let w = wide(r"C:\Windows\win.ini");
            let opened = CreateFileW(
                PCWSTR(w.as_ptr()),
                FILE_GENERIC_READ.0,
                FILE_SHARE_READ,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            );
            let err = opened.as_ref().err().map(|e| e.code());
            drop(opened.map(OwnedHandle));
            let _ = RevertToSelf();
            (level, err)
        });
        let mut c = PipeConn::open(&n).expect("pipe owned by Administrators is accepted");
        c.write_all(&Arc::new(b"hello".to_vec()), 2000).unwrap();
        let (level, err) = t.join().unwrap();
        assert_eq!(level, SecurityIdentification);
        assert_eq!(
            err,
            Some(windows::Win32::Foundation::ERROR_BAD_IMPERSONATION_LEVEL.to_hresult()),
            "acting as the client must be refused"
        );
        drop(c);
        drop(srv);
    }

    /// Finding 1: a pipe created by an ordinary (or non-elevated) principal is owned by that user's
    /// SID — the client refuses it before sending a single byte.
    #[test]
    fn client_refuses_a_pipe_not_owned_by_system_or_administrators() {
        let n = name("squat");
        let user = me();
        let Some(srv) = server(
            &n,
            &format!("O:{user}D:P(A;;GA;;;{user})(A;;GA;;;SY)(A;;GA;;;BA)"),
            true,
            4096,
        ) else {
            return;
        };
        assert_eq!(handle_owner_sid(srv.raw()).unwrap(), user);
        let err = PipeConn::open(&n)
            .err()
            .expect("squatting server must be refused");
        assert!(err.contains("refusing") && err.contains(&user), "{err}");
        drop(srv);
    }

    /// Finding 2: a write to a client that never reads times out, and by the time `write_all`
    /// returns the kernel no longer owns the buffer or the OVERLAPPED — releasing both at once is safe.
    #[test]
    fn write_timeout_drains_before_releasing_buffers() {
        let n = name("stall");
        let Some(srv) = server(
            &n,
            &format!("O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{})", me()),
            true,
            4096,
        ) else {
            return;
        };
        let reader = PipeConn::open(&n).unwrap(); // connected, never reads
        let mut conn = PipeConn::new(srv).unwrap();
        let data = Arc::new(vec![0x5au8; 4 << 20]);
        let t = std::time::Instant::now();
        let r = conn.write_all(&data, 300);
        assert_eq!(r, Err(IoError::Timeout));
        assert!(t.elapsed() >= std::time::Duration::from_millis(290));
        assert!(
            conn.idle(),
            "returned while the write still owned its buffer/OVERLAPPED"
        );
        assert_eq!(
            Arc::strong_count(&data),
            1,
            "write_all no longer holds the bytes"
        );
        drop(data);
        drop(conn);
        // A pending read on the other end is cancelled and drained by Drop.
        let mut reader = reader;
        let _ = reader.start_read();
        drop(reader);
    }
}
