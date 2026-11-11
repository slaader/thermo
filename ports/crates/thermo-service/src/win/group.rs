//! The local group `Thermo Users` (`crate::install::GROUP_NAME`): resolve it for the pipe DACL, create
//! / delete it and add members for the installer, and tell `thermo doctor` whether this account is a
//! member in the account database and in its current logon token (membership is copied into the
//! token at sign-in, so an account added later is refused until it signs in again).

use super::security::{current_user_sid, sid_to_string};
use crate::install::{GROUP_COMMENT, GROUP_NAME};
use thermo_sys::windows::util::wide;
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::NetworkManagement::NetManagement::{
    NetApiBufferFree, NetLocalGroupAdd, NetLocalGroupAddMembers, NetLocalGroupDel,
    NetLocalGroupGetMembers, LOCALGROUP_INFO_1, LOCALGROUP_MEMBERS_INFO_0, MAX_PREFERRED_LENGTH,
};
use windows::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows::Win32::Security::{
    CheckTokenMembership, LookupAccountNameW, SidTypeAlias, PSID, SID_NAME_USE,
};
use windows::Win32::System::SystemInformation::{ComputerNameNetBIOS, GetComputerNameExW};

const NERR_SUCCESS: u32 = 0;
const NERR_GROUP_EXISTS: u32 = 2223;
const NERR_GROUP_NOT_FOUND: u32 = 2220;
const ERROR_ALIAS_EXISTS: u32 = 1379;
const ERROR_NO_SUCH_ALIAS: u32 = 1376;
const ERROR_MEMBER_IN_ALIAS: u32 = 1378;

/// A SID string converted for an API call (freed on drop).
struct Sid(PSID);

impl Sid {
    fn parse(sid: &str) -> Result<Sid, String> {
        let w = wide(sid);
        let mut p = PSID::default();
        unsafe { ConvertStringSidToSidW(PCWSTR(w.as_ptr()), &mut p) }
            .map_err(|_| format!("not a valid SID: {sid}"))?;
        Ok(Sid(p))
    }
}

impl Drop for Sid {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0 .0)));
        }
    }
}

fn computer_name() -> String {
    let mut buf = [0u16; 64];
    let mut n = buf.len() as u32;
    if unsafe { GetComputerNameExW(ComputerNameNetBIOS, Some(PWSTR(buf.as_mut_ptr())), &mut n) }
        .is_ok()
    {
        return String::from_utf16_lossy(&buf[..n as usize]);
    }
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

/// SID of the **local** group `Thermo Users` (looked up as `<COMPUTER>\Thermo Users`, so a domain
/// group of the same name never matches; must be an alias = local group). Err = it does not exist.
pub fn group_sid() -> Result<String, String> {
    let qualified = format!("{}\\{GROUP_NAME}", computer_name());
    let w = wide(&qualified);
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
    }
    .map_err(|e| format!("local group \"{GROUP_NAME}\" not found ({qualified}: {e})"))?;
    if use_ != SidTypeAlias {
        return Err(format!(
            "\"{qualified}\" is not a local group (SID type {})",
            use_.0
        ));
    }
    sid_to_string(PSID(sid.as_mut_ptr() as *mut _)).ok_or_else(|| "SID conversion failed".into())
}

/// Creates the group. Ok(true) = created now, Ok(false) = it already existed.
pub fn create() -> Result<bool, String> {
    let name = wide(GROUP_NAME);
    let comment = wide(GROUP_COMMENT);
    let info = LOCALGROUP_INFO_1 {
        lgrpi1_name: PWSTR(name.as_ptr() as *mut _),
        lgrpi1_comment: PWSTR(comment.as_ptr() as *mut _),
    };
    let r = unsafe { NetLocalGroupAdd(PCWSTR::null(), 1, &info as *const _ as *const u8, None) };
    match r {
        NERR_SUCCESS => Ok(true),
        NERR_GROUP_EXISTS | ERROR_ALIAS_EXISTS => Ok(false),
        e => Err(format!("NetLocalGroupAdd({GROUP_NAME}): error {e}")),
    }
}

/// Deletes the group (members lose access to the pipe at once). Ok if it did not exist.
pub fn delete() -> Result<(), String> {
    let name = wide(GROUP_NAME);
    match unsafe { NetLocalGroupDel(PCWSTR::null(), PCWSTR(name.as_ptr())) } {
        NERR_SUCCESS | NERR_GROUP_NOT_FOUND | ERROR_NO_SUCH_ALIAS => Ok(()),
        e => Err(format!("NetLocalGroupDel({GROUP_NAME}): error {e}")),
    }
}

/// Adds an account by SID. Ok(true) = added, Ok(false) = already a member.
pub fn add_member(sid: &str) -> Result<bool, String> {
    let s = Sid::parse(sid)?;
    let name = wide(GROUP_NAME);
    let m = LOCALGROUP_MEMBERS_INFO_0 { lgrmi0_sid: s.0 };
    match unsafe {
        NetLocalGroupAddMembers(
            PCWSTR::null(),
            PCWSTR(name.as_ptr()),
            0,
            &m as *const _ as *const u8,
            1,
        )
    } {
        NERR_SUCCESS => Ok(true),
        ERROR_MEMBER_IN_ALIAS => Ok(false),
        e => Err(format!(
            "NetLocalGroupAddMembers({GROUP_NAME}, {sid}): error {e}"
        )),
    }
}

/// Direct members (SID strings).
pub fn members() -> Result<Vec<String>, String> {
    let name = wide(GROUP_NAME);
    let mut buf: *mut u8 = std::ptr::null_mut();
    let (mut read, mut total) = (0u32, 0u32);
    let r = unsafe {
        NetLocalGroupGetMembers(
            PCWSTR::null(),
            PCWSTR(name.as_ptr()),
            0,
            &mut buf,
            MAX_PREFERRED_LENGTH,
            &mut read,
            &mut total,
            None,
        )
    };
    if r != NERR_SUCCESS {
        if !buf.is_null() {
            unsafe {
                NetApiBufferFree(Some(buf as *const _));
            }
        }
        return Err(format!("NetLocalGroupGetMembers({GROUP_NAME}): error {r}"));
    }
    let mut out = Vec::new();
    if !buf.is_null() {
        let items = unsafe {
            std::slice::from_raw_parts(buf as *const LOCALGROUP_MEMBERS_INFO_0, read as usize)
        };
        out.extend(items.iter().filter_map(|m| sid_to_string(m.lgrmi0_sid)));
        unsafe {
            NetApiBufferFree(Some(buf as *const _));
        }
    }
    Ok(out)
}

/// Whether the current thread/process token has `sid` as an enabled group.
pub fn token_member(sid: &str) -> Result<bool, String> {
    let s = Sid::parse(sid)?;
    let mut is = BOOL(0);
    unsafe { CheckTokenMembership(None, s.0, &mut is) }
        .map_err(|e| format!("CheckTokenMembership: {e}"))?;
    Ok(is.as_bool())
}

/// For `thermo doctor` / `status`: the group and this account's membership.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Membership {
    pub group_sid: Option<String>,
    pub user_sid: Option<String>,
    /// Listed as a direct member in the account database.
    pub listed: Option<bool>,
    /// The current logon token carries the group (what the pipe's access check sees).
    pub in_token: Option<bool>,
    pub error: Option<String>,
}

pub fn membership() -> Membership {
    let mut m = Membership {
        user_sid: current_user_sid(),
        ..Default::default()
    };
    match group_sid() {
        Ok(g) => {
            m.in_token = token_member(&g).ok();
            match members() {
                Ok(list) => {
                    m.listed = m.user_sid.as_ref().map(|u| list.iter().any(|x| x == u));
                }
                Err(e) => m.error = Some(e),
            }
            m.group_sid = Some(g);
        }
        Err(e) => m.error = Some(e),
    }
    m
}
