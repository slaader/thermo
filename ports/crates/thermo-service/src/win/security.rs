//! Pipe security: a protected DACL granting SYSTEM and Administrators full access and exactly one
//! configured user read/write (without FILE_CREATE_PIPE_INSTANCE, so that user can never create a
//! server instance of the name); plus SID helpers. Remote (SMB) clients are refused by the pipe mode
//! PIPE_REJECT_REMOTE_CLIENTS. A deny ACE for NETWORK (S-1-5-2) is deliberately *not* used: local
//! processes of an SSH session carry that SID, and the `thermo` CLI must work over SSH as on the Mac.

use thermo_sys::windows::util::{from_wide, wide, OwnedHandle};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    ConvertStringSidToSidW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, LookupAccountNameW, LookupAccountSidW, TokenUser, PSECURITY_DESCRIPTOR,
    PSID, SECURITY_ATTRIBUTES, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// FILE_GENERIC_READ | FILE_WRITE_DATA. Deliberately not FILE_APPEND_DATA (= FILE_CREATE_PIPE_INSTANCE).
pub const USER_PIPE_RIGHTS: u32 = 0x0012_0089 | 0x0000_0002;

pub fn pipe_sddl(user_sid: &str) -> String {
    format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x{USER_PIPE_RIGHTS:08x};;;{user_sid})")
}

/// Owns the self-relative security descriptor for the lifetime of the pipe server.
pub struct PipeSecurity {
    sd: PSECURITY_DESCRIPTOR,
    pub sddl: String,
}

unsafe impl Send for PipeSecurity {}
unsafe impl Sync for PipeSecurity {}

impl PipeSecurity {
    pub fn new(user_sid: &str) -> Result<Self, String> {
        validate_sid(user_sid)?;
        let sddl = pipe_sddl(user_sid);
        let w = wide(&sddl);
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(w.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
            .map_err(|e| format!("security descriptor {sddl}: {e}"))?;
        }
        Ok(PipeSecurity { sd, sddl })
    }

    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.sd.0,
            bInheritHandle: false.into(),
        }
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.sd.0)));
        }
    }
}

pub fn validate_sid(sid: &str) -> Result<(), String> {
    let w = wide(sid);
    let mut p = PSID::default();
    unsafe {
        ConvertStringSidToSidW(PCWSTR(w.as_ptr()), &mut p)
            .map_err(|_| format!("not a valid SID: {sid}"))?;
        let _ = LocalFree(Some(HLOCAL(p.0)));
    }
    Ok(())
}

fn sid_to_string(sid: PSID) -> Option<String> {
    unsafe {
        let mut s = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut s).ok()?;
        let out = s.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(s.0 as *mut _)));
        out
    }
}

/// User SID of a token.
pub fn token_user_sid(token: HANDLE) -> Option<String> {
    unsafe {
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut _),
            len,
            &mut len,
        )
        .ok()?;
        sid_to_string((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid)
    }
}

pub fn current_user_sid() -> Option<String> {
    unsafe {
        let mut t = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t).ok()?;
        let t = OwnedHandle(t);
        token_user_sid(t.raw())
    }
}

/// DOMAIN\name → SID string.
pub fn lookup_account(name: &str) -> Result<String, String> {
    let w = wide(name);
    let mut sid = vec![0u8; 256];
    let mut sid_len = sid.len() as u32;
    let mut domain = vec![0u16; 256];
    let mut domain_len = domain.len() as u32;
    let mut use_ = SID_NAME_USE::default();
    unsafe {
        LookupAccountNameW(
            PCWSTR::null(),
            PCWSTR(w.as_ptr()),
            Some(PSID(sid.as_mut_ptr() as *mut _)),
            &mut sid_len,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut domain_len,
            &mut use_,
        )
        .map_err(|e| format!("LookupAccountName({name}): {e}"))?;
    }
    sid_to_string(PSID(sid.as_mut_ptr() as *mut _)).ok_or_else(|| "SID conversion failed".into())
}

/// SID string → DOMAIN\name (or the SID itself when it does not resolve).
pub fn account_name(sid: &str) -> String {
    let w = wide(sid);
    let mut p = PSID::default();
    unsafe {
        if ConvertStringSidToSidW(PCWSTR(w.as_ptr()), &mut p).is_err() {
            return sid.to_string();
        }
        let mut name = vec![0u16; 256];
        let mut domain = vec![0u16; 256];
        let (mut nl, mut dl) = (name.len() as u32, domain.len() as u32);
        let mut use_ = SID_NAME_USE::default();
        let r = LookupAccountSidW(
            PCWSTR::null(),
            p,
            Some(PWSTR(name.as_mut_ptr())),
            &mut nl,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut dl,
            &mut use_,
        );
        let _ = LocalFree(Some(HLOCAL(p.0)));
        match r {
            Ok(()) => format!("{}\\{}", from_wide(&domain), from_wide(&name)),
            Err(_) => sid.to_string(),
        }
    }
}
