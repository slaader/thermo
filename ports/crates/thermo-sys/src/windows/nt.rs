//! `NtQuerySystemInformation` calls with reusable, growing buffers (no allocation per sample once the
//! buffer has grown to fit).

use crate::model::CpuTimes;
use crate::ntinfo;
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS};

const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC0000004u32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC0000023u32 as i32;
const SYSTEM_PROCESS_INFORMATION: i32 = 5;
const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: i32 = 8;
const SYSTEM_PAGEFILE_INFORMATION: i32 = 18;

#[link(name = "ntdll")]
unsafe extern "system" {
    /// Group-aware variant (input = USHORT processor group); not projected by the `windows` crate.
    fn NtQuerySystemInformationEx(
        class: i32,
        input: *const core::ffi::c_void,
        input_len: u32,
        info: *mut core::ffi::c_void,
        info_len: u32,
        ret: *mut u32,
    ) -> i32;
}

/// 8-byte aligned growable buffer.
#[derive(Default)]
pub struct NtBuffer {
    words: Vec<u64>,
}

impl NtBuffer {
    fn bytes(&mut self, len: usize) -> &mut [u8] {
        let words = len.div_ceil(8);
        if self.words.len() < words {
            self.words.resize(words, 0);
        }
        unsafe {
            std::slice::from_raw_parts_mut(self.words.as_mut_ptr() as *mut u8, self.words.len() * 8)
        }
    }

    /// Calls the query until the buffer fits; returns the number of valid bytes.
    fn query(&mut self, class: i32) -> Result<(usize, usize), String> {
        let mut len = (self.words.len() * 8).max(64 * 1024);
        for _ in 0..8 {
            let buf = self.bytes(len);
            let mut ret = 0u32;
            let status = unsafe {
                NtQuerySystemInformation(
                    SYSTEM_INFORMATION_CLASS(class),
                    buf.as_mut_ptr() as *mut _,
                    buf.len() as u32,
                    &mut ret,
                )
            };
            if status.0 >= 0 {
                return Ok((buf.as_ptr() as usize, ret as usize));
            }
            if status.0 == STATUS_INFO_LENGTH_MISMATCH || status.0 == STATUS_BUFFER_TOO_SMALL {
                // Processes can appear between the size probe and the call: leave headroom.
                len = (ret as usize).max(len) + len / 2;
                continue;
            }
            return Err(format!(
                "NtQuerySystemInformation({class}) failed: 0x{:08X}",
                status.0 as u32
            ));
        }
        Err(format!(
            "NtQuerySystemInformation({class}): buffer kept growing"
        ))
    }

    fn data(&self, len: usize) -> &[u8] {
        let all = unsafe {
            std::slice::from_raw_parts(self.words.as_ptr() as *const u8, self.words.len() * 8)
        };
        &all[..len.min(all.len())]
    }
}

pub struct NtReader {
    cpu: NtBuffer,
    procs: NtBuffer,
    pagefile: NtBuffer,
    groups: Vec<u16>,
}

impl NtReader {
    pub fn new(group_count: usize) -> Self {
        NtReader {
            cpu: NtBuffer::default(),
            procs: NtBuffer::default(),
            pagefile: NtBuffer::default(),
            groups: (0..group_count.max(1) as u16).collect(),
        }
    }

    /// Per logical CPU cumulative times, in dense id order (group by group).
    pub fn cpu_times(&mut self) -> Result<Vec<CpuTimes>, String> {
        if self.groups.len() == 1 {
            let (_, len) = self.cpu.query(SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION)?;
            return Ok(ntinfo::parse_processor_performance(self.cpu.data(len)));
        }
        let mut out = Vec::new();
        for &g in &self.groups {
            let buf = self.cpu.bytes(64 * 48 + 64);
            let mut ret = 0u32;
            let status = unsafe {
                NtQuerySystemInformationEx(
                    SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION,
                    &g as *const u16 as *const _,
                    2,
                    buf.as_mut_ptr() as *mut _,
                    buf.len() as u32,
                    &mut ret,
                )
            };
            if status < 0 {
                return Err(format!(
                    "NtQuerySystemInformationEx(8, group {g}) failed: 0x{:08X}",
                    status as u32
                ));
            }
            out.extend(ntinfo::parse_processor_performance(&buf[..ret as usize]));
        }
        Ok(out)
    }

    pub fn processes(&mut self, with_threads: bool) -> Result<Vec<ntinfo::RawProcess>, String> {
        let (base, len) = self.procs.query(SYSTEM_PROCESS_INFORMATION)?;
        ntinfo::parse_process_information(self.procs.data(len), base, with_threads)
    }

    pub fn pagefiles(&mut self) -> Result<Vec<ntinfo::PageFile>, String> {
        let (_, len) = self.pagefile.query(SYSTEM_PAGEFILE_INFORMATION)?;
        Ok(ntinfo::parse_pagefiles(self.pagefile.data(len)))
    }
}
