//! Decoders for the classic (MOF) kernel event payloads used by the scheduler trace. Pure byte
//! parsing, so it is unit-tested on every OS. Layouts: MSDN "CSwitch class", "Thread_TypeGroup1",
//! "Process_TypeGroup1", "DPC class", "ISR class". Fields are packed little-endian; pointer-sized
//! fields depend on the event header's 32/64-bit flag.

/// Provider GUIDs of the NT kernel logger event classes, as u128 (`GUID::to_u128` form).
pub const THREAD_GUID: u128 = 0x3d6fa8d1_fe05_11d0_9dda_00c04fd7ba7c;
pub const PROCESS_GUID: u128 = 0x3d6fa8d0_fe05_11d0_9dda_00c04fd7ba7c;
pub const PERFINFO_GUID: u128 = 0xce1dbfb4_137e_4da6_87b0_3f59aa102cbc;
/// EventTraceGuid: logfile header (0), Extension (5), EndExtension (32) — markers, not losses.
pub const EVENT_TRACE_GUID: u128 = 0x68fdd900_4a3e_11d1_84f4_0000f80464e3;
/// RT_LostEvent class: RTLostEvent (32), RTLostBuffer (33), RTLostFile (34).
pub const LOST_EVENT_GUID: u128 = 0x6a399ae0_4bc6_4de9_870b_3657f8947e7e;

pub mod opcode {
    pub const START: u8 = 1;
    pub const END: u8 = 2;
    pub const DC_START: u8 = 3;
    pub const DC_END: u8 = 4;
    pub const CSWITCH: u8 = 36;
    pub const THREAD_DPC: u8 = 66;
    pub const ISR: u8 = 67;
    pub const DPC: u8 = 68;
    pub const TIMER_DPC: u8 = 69;
    pub const RT_LOST_EVENT: u8 = 32;
    pub const RT_LOST_BUFFER: u8 = 33;
    pub const RT_LOST_FILE: u8 = 34;
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    b.get(o..o + 8)
        .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CSwitch {
    pub new_tid: u32,
    pub old_tid: u32,
    pub new_priority: i8,
    pub old_priority: i8,
    pub previous_cstate: u8,
    pub old_wait_reason: i8,
    pub old_wait_mode: i8,
    pub old_state: i8,
    pub new_wait_time: u32,
}

/// CSwitch (opcode 36, version 2+): 24 bytes, no pointers.
pub fn parse_cswitch(b: &[u8]) -> Option<CSwitch> {
    if b.len() < 20 {
        return None;
    }
    Some(CSwitch {
        new_tid: u32_at(b, 0)?,
        old_tid: u32_at(b, 4)?,
        new_priority: b[8] as i8,
        old_priority: b[9] as i8,
        previous_cstate: b[10],
        old_wait_reason: b[12] as i8,
        old_wait_mode: b[13] as i8,
        old_state: b[14] as i8,
        new_wait_time: u32_at(b, 16)?,
    })
}

/// Thread_TypeGroup1 (Start/End/DCStart/DCEnd): ProcessId, TThreadId lead every version.
pub fn parse_thread(b: &[u8]) -> Option<(u32, u32)> {
    Some((u32_at(b, 0)?, u32_at(b, 4)?))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessEvent {
    pub pid: u32,
    pub parent_pid: u32,
    pub session: u32,
    pub image_name: String,
}

/// Process_TypeGroup1 (Start/End/DCStart/DCEnd), versions 3 and 4+ (4 adds Flags).
/// `UserSID` is a TOKEN_USER (two pointers) followed by the SID, or a single zero ULONG when absent.
pub fn parse_process(b: &[u8], version: u8, pointer_size: usize) -> Option<ProcessEvent> {
    if pointer_size != 4 && pointer_size != 8 {
        return None;
    }
    let p = pointer_size;
    let mut o = p; // UniqueProcessKey
    let pid = u32_at(b, o)?;
    let parent_pid = u32_at(b, o + 4)?;
    let session = u32_at(b, o + 8)?;
    o += 16; // ProcessId, ParentId, SessionId, ExitStatus
    o += p; // DirectoryTableBase
    if version >= 4 {
        o += 4; // Flags
    }
    // UserSID
    if u32_at(b, o)? == 0 {
        o += 4;
    } else {
        o += 2 * p;
        let sub_authorities = *b.get(o + 1)? as usize;
        if sub_authorities > 15 {
            return None;
        }
        o += 8 + 4 * sub_authorities;
    }
    let rest = b.get(o..)?;
    let end = rest.iter().position(|&c| c == 0)?;
    let raw = &rest[..end];
    if raw.iter().any(|&c| c < 0x20) {
        return None;
    }
    Some(ProcessEvent {
        pid,
        parent_pid,
        session,
        image_name: String::from_utf8_lossy(raw).into_owned(),
    })
}

/// DPC / ThreadDPC / TimerDPC / ISR: `InitialTime` (QPC ticks of the start) is the first field.
pub fn parse_initial_time(b: &[u8]) -> Option<u64> {
    u64_at(b, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cswitch_layout() {
        let mut b = vec![0u8; 24];
        b[0..4].copy_from_slice(&1234u32.to_le_bytes());
        b[4..8].copy_from_slice(&5678u32.to_le_bytes());
        b[8] = 9;
        b[9] = (-1i8) as u8;
        b[10] = 2;
        b[12] = 6; // WrUserRequest
        b[14] = 5; // Waiting
        b[16..20].copy_from_slice(&42u32.to_le_bytes());
        let c = parse_cswitch(&b).unwrap();
        assert_eq!(
            (c.new_tid, c.old_tid, c.new_priority, c.old_priority),
            (1234, 5678, 9, -1)
        );
        assert_eq!(
            (
                c.previous_cstate,
                c.old_wait_reason,
                c.old_state,
                c.new_wait_time
            ),
            (2, 6, 5, 42)
        );
        assert!(parse_cswitch(&b[..10]).is_none());
    }

    #[test]
    fn thread_layout() {
        let mut b = vec![0u8; 72];
        b[0..4].copy_from_slice(&4u32.to_le_bytes());
        b[4..8].copy_from_slice(&88u32.to_le_bytes());
        assert_eq!(parse_thread(&b), Some((4, 88)));
    }

    fn process_payload(version: u8, p: usize, sid: bool, name: &str) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(std::iter::repeat_n(0xAAu8, p)); // UniqueProcessKey
        b.extend(1234u32.to_le_bytes());
        b.extend(1000u32.to_le_bytes());
        b.extend(1u32.to_le_bytes());
        b.extend(259i32.to_le_bytes()); // STILL_ACTIVE
        b.extend(std::iter::repeat_n(0xBBu8, p)); // DirectoryTableBase
        if version >= 4 {
            b.extend(0u32.to_le_bytes());
        }
        if sid {
            b.extend(std::iter::repeat_n(0x11u8, 2 * p)); // TOKEN_USER {PSID, Attributes} (non-zero first word)
            b.extend([1u8, 5, 0, 0, 0, 0, 0, 5]); // S-1-5 with 5 sub-authorities
            for sa in [21u32, 1, 2, 3, 1001] {
                b.extend(sa.to_le_bytes());
            }
        } else {
            b.extend(0u32.to_le_bytes());
        }
        b.extend(name.as_bytes());
        b.push(0);
        for _ in 0..3 {
            b.extend([b'x', 0, 0, 0]); // wide strings that follow
        }
        b
    }

    #[test]
    fn process_v4_with_sid_64bit() {
        let b = process_payload(4, 8, true, "notepad.exe");
        let e = parse_process(&b, 4, 8).unwrap();
        assert_eq!(
            e,
            ProcessEvent {
                pid: 1234,
                parent_pid: 1000,
                session: 1,
                image_name: "notepad.exe".into()
            }
        );
    }

    #[test]
    fn process_v3_without_sid_32bit() {
        let b = process_payload(3, 4, false, "System");
        assert_eq!(parse_process(&b, 3, 4).unwrap().image_name, "System");
    }

    #[test]
    fn process_garbage_is_rejected() {
        let mut b = process_payload(4, 8, true, "a.exe");
        b.truncate(30);
        assert!(parse_process(&b, 4, 8).is_none());
    }
}
