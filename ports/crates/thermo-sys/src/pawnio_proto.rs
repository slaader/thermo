//! The PawnIO device IO control protocol, OS-neutral (buffers, codes, pinned modules) so it is
//! unit-tested on every OS; the Windows back end (`windows::pawnio`) only opens the device and calls
//! `DeviceIoControl`.
//!
//! This is an independent implementation of PawnIO's *device IO control interface*, written from the
//! interface definition (device type, function codes, buffer rules) — PawnIO's GPL-2.0+ licence has
//! an explicit exception for programs that talk to it solely through that interface. No PawnIO or
//! PawnIOLib code is linked, copied or ported. Protocol in our own words:
//!
//! * The driver exposes `\Device\PawnIO` (reachable from Win32 as `\\?\GLOBALROOT\Device\PawnIO`;
//!   the older `\\.\PawnIO` DOS name still exists but is deprecated). Every IOCTL is
//!   `METHOD_BUFFERED`, `FILE_ANY_ACCESS`, device type 41394; the device's own ACL decides who may
//!   open it (Administrators and SYSTEM by default).
//! * **One handle holds at most one module.** `LOAD_BINARY` (function 0x821) takes the whole signed
//!   module file as input: a little-endian `u32` signature length, the signature, then the compiled
//!   Pawn (AMX) image. The official driver checks the signature against its built-in key, then runs
//!   the module's `main`, which may refuse the machine (e.g. `STATUS_NOT_SUPPORTED` on the wrong CPU
//!   vendor/family). A second load on the same handle fails; closing the handle unloads the module.
//! * `EXECUTE_FN` (function 0x841): the input is a 32-byte, NUL-padded ASCII function name that must
//!   start with `ioctl_` and be at most 31 characters, followed by the input arguments as 64-bit
//!   little-endian cells; the output buffer is an array of 64-bit cells whose length the caller
//!   chooses (functions declared with a fixed arity reject other lengths). The NTSTATUS the function
//!   returns becomes the IOCTL's status; on success the driver reports the whole output length.
//! * `VERSION` (function 0x861): a 4-byte output, `major << 16 | minor << 8 | patch`.
//! * PawnIO itself does not serialise hardware access between programs. Modules that use a shared
//!   index/data register pair (the AMD SMN window at PCI 0:0.0 offsets 0x60/0x64) need the caller to
//!   hold the system-wide `Global\Access_PCI` mutex, the convention LibreHardwareMonitor, HWiNFO and
//!   others use for PCI configuration access.

/// `CTL_CODE(device_type, function, method, access)` from the Windows DDK.
pub const fn ctl_code(device_type: u32, function: u32, method: u32, access: u32) -> u32 {
    (device_type << 16) | (access << 14) | (function << 2) | method
}

pub const PAWNIO_DEVICE_TYPE: u32 = 41394;
const METHOD_BUFFERED: u32 = 0;
const FILE_ANY_ACCESS: u32 = 0;
pub const IOCTL_PIO_LOAD_BINARY: u32 =
    ctl_code(PAWNIO_DEVICE_TYPE, 0x821, METHOD_BUFFERED, FILE_ANY_ACCESS);
pub const IOCTL_PIO_EXECUTE_FN: u32 =
    ctl_code(PAWNIO_DEVICE_TYPE, 0x841, METHOD_BUFFERED, FILE_ANY_ACCESS);
pub const IOCTL_PIO_VERSION: u32 =
    ctl_code(PAWNIO_DEVICE_TYPE, 0x861, METHOD_BUFFERED, FILE_ANY_ACCESS);

/// Win32 paths of the device, preferred first.
pub const DEVICE_PATHS: [&str; 2] = [r"\\?\GLOBALROOT\Device\PawnIO", r"\\.\PawnIO"];

pub const FN_NAME_LEN: usize = 32;

/// The `EXECUTE_FN` input buffer: name padded to 32 bytes, then the cells.
pub fn encode_execute(name: &str, input: &[u64]) -> Result<Vec<u8>, String> {
    if !name.starts_with("ioctl_") || !name.is_ascii() || name.len() >= FN_NAME_LEN {
        return Err(format!(
            "PawnIO function name {name:?} must be ASCII, start with ioctl_ and be under 32 bytes"
        ));
    }
    let mut b = vec![0u8; FN_NAME_LEN + 8 * input.len()];
    b[..name.len()].copy_from_slice(name.as_bytes());
    for (i, v) in input.iter().enumerate() {
        b[FN_NAME_LEN + 8 * i..FN_NAME_LEN + 8 * (i + 1)].copy_from_slice(&v.to_le_bytes());
    }
    Ok(b)
}

/// Output cells from the `EXECUTE_FN` output buffer.
pub fn decode_cells(b: &[u8]) -> Vec<u64> {
    b.chunks_exact(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

/// `IOCTL_PIO_VERSION` → "2.2.0".
pub fn version_string(v: u32) -> String {
    format!("{}.{}.{}", v >> 16, (v >> 8) & 0xFF, v & 0xFF)
}

/// Structural check of a module file before it is sent: a signature length that fits and a non-empty
/// image after it. (The driver verifies the signature itself; this only catches truncated files.)
pub fn check_module_layout(b: &[u8]) -> Result<(), String> {
    let Some(len) = b
        .get(..4)
        .map(|h| u32::from_le_bytes(h.try_into().unwrap()))
    else {
        return Err("module file shorter than its header".into());
    };
    if len == 0 || len as usize + 4 >= b.len() {
        return Err(format!(
            "module file layout invalid (signature length {len}, file {} bytes)",
            b.len()
        ));
    }
    Ok(())
}

/// An official signed module from PawnIO.Modules, pinned by SHA-256. Thermo loads only these exact
/// files; they are shipped unmodified next to Thermo (see `ports/third_party/pawnio-modules`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct PinnedModule {
    pub file: &'static str,
    pub sha256: &'static str,
    pub size: u64,
    pub release: &'static str,
}

/// PawnIO.Modules release 0.2.11 (2026-08-30), `release_0_2_11.zip`
/// (SHA-256 43608cb89bc84247fef1368a139013f7d043e17db6d6c8dfc9b46bf0905a81f4).
pub const MODULES_RELEASE: &str = "0.2.11";

pub const AMD_FAMILY_17: PinnedModule = PinnedModule {
    file: "AMDFamily17.bin",
    sha256: "dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91",
    size: 10652,
    release: MODULES_RELEASE,
};

pub const INTEL_MSR: PinnedModule = PinnedModule {
    file: "IntelMSR.bin",
    sha256: "d6ed85d65ab17a22f813ef98207d6d537155ee2ded5976a21cb48413c9b92e5f",
    size: 5324,
    release: MODULES_RELEASE,
};

/// Lower-case hex of a digest.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Where to get the PawnIO driver: its author asks that users be sent to its own site (the PawnIO
/// driver is neither shipped nor installed by Thermo since build 121).
pub const PAWNIO_URL: &str = "https://pawnio.eu";

/// Every CPU-temperature reason that means "the PawnIO driver is not installed (or not running)"
/// starts with this (`windows::cputemp`); other reasons (an unsupported CPU, no service, a refused
/// module) do not.
pub const NEEDS_PAWNIO_DRIVER: &str = "needs the PawnIO driver";

/// Whether a CPU-temperature gap reason is a missing PawnIO driver (the app then links to
/// [`PAWNIO_URL`]).
pub fn reason_needs_pawnio_driver(reason: &str) -> bool {
    reason.starts_with(NEEDS_PAWNIO_DRIVER)
}

/// Win32 error → the reason class the UI and CLI show. Values are the documented Win32 codes the
/// I/O manager produces from the driver's NTSTATUS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PawnIoFailure {
    /// The device does not exist: PawnIO not installed, or its driver not running.
    NotInstalled,
    /// The device ACL refused the caller (PawnIO defaults to Administrators and SYSTEM).
    AccessDenied,
    /// The module's `main` refused this CPU (`STATUS_NOT_SUPPORTED`).
    UnsupportedCpu,
    /// The driver refused the module's signature.
    SignatureRejected,
    /// The pinned module file is missing or differs from the pinned hash.
    ModuleFile,
    Other,
}

pub fn classify_open_error(win32: u32) -> PawnIoFailure {
    match win32 {
        // ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_NO_SUCH_DEVICE, ERROR_DEV_NOT_EXIST
        2 | 3 | 433 | 55 => PawnIoFailure::NotInstalled,
        5 => PawnIoFailure::AccessDenied,
        _ => PawnIoFailure::Other,
    }
}

pub fn classify_load_error(win32: u32) -> PawnIoFailure {
    match win32 {
        // ERROR_NOT_SUPPORTED
        50 => PawnIoFailure::UnsupportedCpu,
        // The driver's STATUS_INVALID_SIGNATURE (0xC000A000) reaches Win32 as NTE_BAD_SIGNATURE
        // 0x80090006 ("Invalid Signature") — measured on the test PC with a module whose image byte
        // or signature byte was flipped. ERROR_INVALID_IMAGE_HASH (577) for completeness.
        0x8009_0006 | 577 => PawnIoFailure::SignatureRejected,
        5 => PawnIoFailure::AccessDenied,
        _ => PawnIoFailure::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_codes() {
        assert_eq!(PAWNIO_DEVICE_TYPE, 0xA1B2);
        assert_eq!(IOCTL_PIO_LOAD_BINARY, 0xA1B2_2084);
        assert_eq!(IOCTL_PIO_EXECUTE_FN, 0xA1B2_2104);
        assert_eq!(IOCTL_PIO_VERSION, 0xA1B2_2184);
        // CTL_CODE against a well-known DDK value: IOCTL_STORAGE_QUERY_PROPERTY = 0x002D1400.
        assert_eq!(ctl_code(0x2D, 0x500, 0, 0), 0x002D_1400);
    }

    #[test]
    fn execute_buffer() {
        let b = encode_execute("ioctl_read_smn", &[0x0005_9800]).unwrap();
        assert_eq!(b.len(), 40);
        assert_eq!(&b[..14], b"ioctl_read_smn");
        assert!(b[14..32].iter().all(|&c| c == 0));
        assert_eq!(&b[32..40], &0x0005_9800u64.to_le_bytes());
        assert_eq!(encode_execute("ioctl_x", &[]).unwrap().len(), 32);
        assert!(
            encode_execute("read_smn", &[1]).is_err(),
            "needs ioctl_ prefix"
        );
        let name = |n: usize| format!("ioctl_{}", "x".repeat(n - 6));
        assert!(
            encode_execute(&name(32), &[]).is_err(),
            "32 bytes leaves no NUL"
        );
        assert!(encode_execute(&name(31), &[]).is_ok());
        assert!(encode_execute("ioctl_ž", &[]).is_err());
    }

    #[test]
    fn cells_and_version() {
        let mut b = Vec::new();
        b.extend_from_slice(&7u64.to_le_bytes());
        b.extend_from_slice(&u64::MAX.to_le_bytes());
        b.push(1); // a trailing partial cell is ignored
        assert_eq!(decode_cells(&b), vec![7, u64::MAX]);
        assert_eq!(version_string(0x0002_0200), "2.2.0");
        assert_eq!(version_string(0x0002_010A), "2.1.10");
    }

    #[test]
    fn module_layout() {
        let mut m = 512u32.to_le_bytes().to_vec();
        m.extend(std::iter::repeat_n(0u8, 512));
        assert!(
            check_module_layout(&m).is_err(),
            "no image after the signature"
        );
        m.extend_from_slice(b"AMX");
        assert!(check_module_layout(&m).is_ok());
        assert!(check_module_layout(&[1, 0]).is_err());
        assert!(check_module_layout(&0u32.to_le_bytes()).is_err());
        assert!(check_module_layout(&[0xFF, 0xFF, 0xFF, 0xFF, 0]).is_err());
    }

    #[test]
    fn error_classes() {
        assert_eq!(classify_open_error(2), PawnIoFailure::NotInstalled);
        assert_eq!(classify_open_error(5), PawnIoFailure::AccessDenied);
        assert_eq!(classify_load_error(50), PawnIoFailure::UnsupportedCpu);
        assert_eq!(
            classify_load_error(0x8009_0006),
            PawnIoFailure::SignatureRejected
        );
        // ERROR_ALREADY_INITIALIZED: a second load on the same handle.
        assert_eq!(classify_load_error(1247), PawnIoFailure::Other);
        assert_eq!(classify_load_error(31), PawnIoFailure::Other);
        assert_eq!(hex(&[0x00, 0xAB, 0x7F]), "00ab7f");
    }

    /// The module files committed under `ports/third_party/pawnio-modules` are exactly the pinned ones
    /// (size here; the SHA-256 is checked by the Windows test that uses CNG).
    #[test]
    fn committed_modules_match_pins() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../third_party/pawnio-modules");
        for m in [AMD_FAMILY_17, INTEL_MSR] {
            let b = std::fs::read(dir.join(m.file)).expect(m.file);
            assert_eq!(b.len() as u64, m.size, "{}", m.file);
            check_module_layout(&b).unwrap();
        }
    }

    #[test]
    fn only_a_missing_driver_links_to_pawnio() {
        assert!(reason_needs_pawnio_driver(
            "needs the PawnIO driver (not installed or not running): this CPU's temperature has no driver-free source on Windows (open: 2)"
        ));
        assert!(reason_needs_pawnio_driver(
            "needs the PawnIO driver (a LibreHardwareMonitor/OpenHardwareMonitor WMI namespace is present, but Thermo does not read it)"
        ));
        for other in [
            "unavailable (needs the Thermo service and PawnIO): the PawnIO device is restricted to Administrators and SYSTEM",
            "PawnIO: this CPU is not supported by the module",
            "PawnIO CPU temperature: not an x86-64 CPU",
            "disabled by configuration (PawnIO not used)",
        ] {
            assert!(!reason_needs_pawnio_driver(other), "{other}");
        }
        assert_eq!(PAWNIO_URL, "https://pawnio.eu");
    }
}
