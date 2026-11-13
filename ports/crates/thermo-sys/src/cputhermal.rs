//! OS-neutral decoding of the CPU thermal and energy registers that the Windows back end reads through
//! the PawnIO driver (`windows::pawnio`). Pure functions only, unit-tested on every OS.
//!
//! Sources (register layouts are facts from public documentation; the code here is our own):
//! * **AMD Zen Tctl** — SMN `0x0005_9800` (`THM_TCON_CUR_TMP`): bits 31:21 = temperature in 0.125 °C
//!   steps; bit 19 (`CUR_TEMP_RANGE_SEL`) or bits 17:16 both set (`CUR_TEMP_TJ_SEL`) mean the value is
//!   offset by −49 °C. Linux `drivers/hwmon/k10temp.c` (`get_raw_temp`, `ZEN_CUR_TEMP_*`).
//! * **AMD Zen Tccd** — SMN `0x0005_9800 + ccd_offset + 4·ccd`: bit 11 = valid, bits 10:0 =
//!   temperature in 0.125 °C steps, always offset by −49 °C. Per-family `ccd_offset` and CCD count
//!   from the same driver (`k10temp_probe`, `ZEN_CCD_TEMP*`).
//! * **AMD Tctl offsets** (Tdie = Tctl − offset) — `tctl_offset_table` in k10temp.c, matching AMD's
//!   statements for the Ryzen 1000/2000 X parts and Threadripper 1000/2000.
//! * **AMD RAPL** — `MSR C001_0299` (`RAPL_PWR_UNIT`) bits 12:8 = energy status unit (J = 1/2^ESU),
//!   `MSR C001_029B` (`PKG_ENERGY_STAT`) bits 31:0 = package energy counter (wraps). AMD PPR for
//!   family 17h/19h (e.g. #56214 for 19h model 21h), Linux `arch/x86/events/rapl.c`.
//! * **Intel** — Intel SDM vol. 4: `IA32_TEMPERATURE_TARGET` (1A2h) bits 23:16 = TjMax (°C);
//!   `IA32_THERM_STATUS` (19Ch) bits 22:16 = digital readout (°C below TjMax), bit 31 = reading valid;
//!   `IA32_PACKAGE_THERM_STATUS` (1B1h) bits 22:16 = package digital readout (needs CPUID.06H:EAX[6]);
//!   `MSR_RAPL_POWER_UNIT` (606h) bits 12:8 = ESU; `MSR_PKG_ENERGY_STATUS` (611h) bits 31:0.
//!   **Unverified on hardware** (the test PC is a Ryzen).

use serde::Serialize;

// ---------------------------------------------------------------------------------------------
// CPUID
// ---------------------------------------------------------------------------------------------

/// Displayed family and model from CPUID leaf 1 EAX (the rule both vendors document: the extended
/// family is added only when the base family is 0Fh; the extended model is prepended for base family
/// 0Fh, and on Intel also for base family 06h).
pub fn cpu_family_model(eax: u32, intel: bool) -> (u32, u32) {
    let base_family = (eax >> 8) & 0xF;
    let base_model = (eax >> 4) & 0xF;
    let ext_family = (eax >> 20) & 0xFF;
    let ext_model = (eax >> 16) & 0xF;
    let family = if base_family == 0xF {
        base_family + ext_family
    } else {
        base_family
    };
    let model = if base_family == 0xF || (intel && base_family == 0x6) {
        (ext_model << 4) | base_model
    } else {
        base_model
    };
    (family, model)
}

// ---------------------------------------------------------------------------------------------
// AMD Zen (families 17h–1Ah)
// ---------------------------------------------------------------------------------------------

/// SMN address of `THM_TCON_CUR_TMP` (Tctl), the same on every Zen family.
pub const ZEN_TCTL_SMN: u32 = 0x0005_9800;

/// Tctl in °C from the raw `THM_TCON_CUR_TMP` value.
pub fn zen_tctl_celsius(reg: u32) -> f64 {
    let mut c = (reg >> 21) as f64 * 0.125;
    let range_sel = reg & (1 << 19) != 0;
    let tj_sel = (reg >> 16) & 0x3 == 0x3;
    if range_sel || tj_sel {
        c -= 49.0;
    }
    c
}

/// Tccd in °C from one per-CCD register, `None` when the valid bit is clear or the read returned the
/// all-ones PCI error pattern (which would otherwise pass the valid-bit check).
pub fn zen_ccd_celsius(reg: u32) -> Option<f64> {
    if reg == u32::MAX || reg & (1 << 11) == 0 {
        return None;
    }
    Some((reg & 0x7FF) as f64 * 0.125 - 49.0)
}

/// Where the per-CCD temperature registers are on one family/model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ZenCcdLayout {
    /// Added to [`ZEN_TCTL_SMN`]; CCD *n* is at `ZEN_TCTL_SMN + ccd_offset + 4·n`.
    pub ccd_offset: u32,
    /// How many CCD slots to probe.
    pub max_ccds: u32,
    pub generation: &'static str,
    /// Read and checked on real hardware by this project (only the test PC's Ryzen 9 5900X so far).
    pub verified_on_hardware: bool,
}

impl ZenCcdLayout {
    pub fn ccd_address(&self, ccd: u32) -> u32 {
        ZEN_TCTL_SMN + self.ccd_offset + 4 * ccd
    }
}

/// True for the families the AMDFamily17 PawnIO module accepts (17h–1Ah).
pub fn is_zen_family(family: u32) -> bool {
    (0x17..=0x1A).contains(&family)
}

/// The per-CCD layout for a Zen family/model (table from Linux k10temp.c). `None` = the model is not
/// in the table, so only Tctl is reported.
pub fn zen_ccd_layout(family: u32, model: u32) -> Option<ZenCcdLayout> {
    let l = |ccd_offset, max_ccds, generation, verified| ZenCcdLayout {
        ccd_offset,
        max_ccds,
        generation,
        verified_on_hardware: verified,
    };
    Some(match (family, model) {
        (0x17, 0x01 | 0x08 | 0x11 | 0x18) => l(0x154, 4, "Zen / Zen+", false),
        (0x17, 0x31 | 0x47 | 0x60 | 0x68 | 0x71) => l(0x154, 8, "Zen 2", false),
        (0x17, 0xA0..=0xAF) => l(0x300, 8, "Zen 2 (Mendocino)", false),
        // Ryzen 5000 desktop (Vermeer), family 19h model 21h: the test PC's Ryzen 9 5900X.
        (0x19, 0x21) => l(0x154, 8, "Zen 3 (Vermeer)", true),
        (0x19, 0x00..=0x01 | 0x08 | 0x50..=0x5F) => l(0x154, 8, "Zen 3", false),
        (0x19, 0x40..=0x4F) => l(0x300, 8, "Zen 3+ (Rembrandt)", false),
        (0x19, 0x60..=0x7F) => l(0x308, 8, "Zen 4 (Raphael / Phoenix)", false),
        (0x19, 0x10..=0x1F | 0xA0..=0xAF) => l(0x300, 12, "Zen 4 (Genoa / Bergamo)", false),
        (0x1A, 0x00..=0x1F) => l(0x1F0, 16, "Zen 5 (Turin)", false),
        (0x1A, 0x40..=0x4F) => l(0x308, 8, "Zen 5 (Granite Ridge)", false),
        _ => return None,
    })
}

/// Tctl − Tdie for the parts whose Tctl is deliberately reported high (k10temp `tctl_offset_table`):
/// family 17h only, matched as a substring of the CPUID brand string.
pub fn zen_tctl_offset(family: u32, brand: &str) -> Option<f64> {
    const TABLE: &[(u32, &str, f64)] = &[
        (0x17, "AMD Ryzen 5 1600X", 20.0),
        (0x17, "AMD Ryzen 7 1700X", 20.0),
        (0x17, "AMD Ryzen 7 1800X", 20.0),
        (0x17, "AMD Ryzen 7 2700X", 10.0),
        (0x17, "AMD Ryzen Threadripper 19", 27.0),
        (0x17, "AMD Ryzen Threadripper 29", 27.0),
    ];
    TABLE
        .iter()
        .find(|(f, name, _)| *f == family && brand.contains(name))
        .map(|(_, _, o)| *o)
}

// ---------------------------------------------------------------------------------------------
// RAPL energy (both vendors use the same unit field layout)
// ---------------------------------------------------------------------------------------------

pub const AMD_MSR_RAPL_PWR_UNIT: u32 = 0xC001_0299;
pub const AMD_MSR_PKG_ENERGY_STAT: u32 = 0xC001_029B;
pub const INTEL_MSR_RAPL_POWER_UNIT: u32 = 0x606;
pub const INTEL_MSR_PKG_ENERGY_STATUS: u32 = 0x611;

/// Joules per count of the energy status counters, from the power-unit MSR (bits 12:8).
pub fn rapl_energy_unit_joules(power_unit: u64) -> f64 {
    let esu = ((power_unit >> 8) & 0x1F) as i32;
    1.0 / 2f64.powi(esu)
}

/// Counts between two reads of a 32-bit energy counter, across one wrap.
pub fn energy_delta(prev: u64, cur: u64) -> u64 {
    let (p, c) = (prev as u32, cur as u32);
    c.wrapping_sub(p) as u64
}

/// Average power in W between two counter reads `dt_ns` apart. `None` for an empty interval.
pub fn rapl_watts(prev: u64, cur: u64, unit_joules: f64, dt_ns: u64) -> Option<f64> {
    if dt_ns == 0 {
        return None;
    }
    Some(energy_delta(prev, cur) as f64 * unit_joules / (dt_ns as f64 / 1e9))
}

// ---------------------------------------------------------------------------------------------
// Intel digital thermal sensor (unverified on hardware)
// ---------------------------------------------------------------------------------------------

pub const INTEL_MSR_THERM_STATUS: u32 = 0x19C;
pub const INTEL_MSR_TEMPERATURE_TARGET: u32 = 0x1A2;
pub const INTEL_MSR_PACKAGE_THERM_STATUS: u32 = 0x1B1;

/// TjMax (°C) from `IA32_TEMPERATURE_TARGET` bits 23:16; `None` when the field is outside what any
/// shipped Intel part reports (some virtual machines and very old parts return 0).
pub fn intel_tjmax(temperature_target: u64) -> Option<f64> {
    let t = ((temperature_target >> 16) & 0xFF) as f64;
    (50.0..=130.0).contains(&t).then_some(t)
}

/// Core temperature from `IA32_THERM_STATUS`: TjMax − digital readout, only when bit 31 (reading
/// valid) is set.
pub fn intel_core_celsius(therm_status: u64, tjmax: f64) -> Option<f64> {
    if therm_status & (1 << 31) == 0 {
        return None;
    }
    Some(tjmax - ((therm_status >> 16) & 0x7F) as f64)
}

/// Package temperature from `IA32_PACKAGE_THERM_STATUS`: TjMax − package digital readout (this
/// register has no valid bit; CPUID.06H:EAX[6] says whether it exists).
pub fn intel_package_celsius(package_therm_status: u64, tjmax: f64) -> f64 {
    tjmax - ((package_therm_status >> 16) & 0x7F) as f64
}

/// The range a CPU die temperature can physically take; anything outside is a decoding or read error,
/// reported as unavailable rather than passed on.
pub fn plausible_cpu_celsius(c: f64) -> bool {
    c.is_finite() && (-20.0..=125.0).contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_model() {
        // Ryzen 9 5900X: CPUID(1).EAX = 0x00A20F10 → family 19h, model 21h ("Family 25 Model 33").
        assert_eq!(cpu_family_model(0x00A2_0F10, false), (0x19, 0x21));
        // Ryzen 7 3700X (Matisse): 0x00870F10 → 17h / 71h.
        assert_eq!(cpu_family_model(0x0087_0F10, false), (0x17, 0x71));
        // Ryzen 7 7700X (Raphael): 0x00A60F12 → 19h / 61h.
        assert_eq!(cpu_family_model(0x00A6_0F12, false), (0x19, 0x61));
        // Ryzen 9 9950X (Granite Ridge): 0x00B40F40 → 1Ah / 44h.
        assert_eq!(cpu_family_model(0x00B4_0F40, false), (0x1A, 0x44));
        // Intel Core i9-12900K (Alder Lake): 0x00090672 → family 6, model 97h.
        assert_eq!(cpu_family_model(0x0009_0672, true), (0x6, 0x97));
        // An AMD base family below 0Fh never gets the extended model.
        assert_eq!(cpu_family_model(0x0001_0A61, false), (0xA, 0x6));
    }

    #[test]
    fn tctl_decoding() {
        let reg = |raw: u32, range_sel: bool| (raw << 21) | if range_sel { 1 << 19 } else { 0 };
        // 45.0 °C without the range select: 45 / 0.125 = 360.
        assert_eq!(zen_tctl_celsius(reg(360, false)), 45.0);
        // With the range select the same field reads 49 °C lower.
        assert_eq!(zen_tctl_celsius(reg(360 + 49 * 8, true)), 45.0);
        // TJ_SEL = 0b11 also applies the −49 °C.
        assert_eq!(zen_tctl_celsius((800 << 21) | (0x3 << 16)), 100.0 - 49.0);
        // TJ_SEL = 0b01 does not.
        assert_eq!(zen_tctl_celsius((800 << 21) | (0x1 << 16)), 100.0);
        // Low bits (other fields) do not leak into the value.
        assert_eq!(zen_tctl_celsius((424 << 21) | 0x0000_FFFF), 53.0);
        // Fractional steps.
        assert_eq!(zen_tctl_celsius(361 << 21), 45.125);
    }

    #[test]
    fn ccd_decoding() {
        // 40.25 °C = (40.25 + 49) / 0.125 = 714 → 0x2CA, with the valid bit.
        assert_eq!(zen_ccd_celsius(0x800 | 714), Some(40.25));
        assert_eq!(zen_ccd_celsius(714), None, "valid bit clear");
        assert_eq!(zen_ccd_celsius(0), None, "absent CCD reads 0");
        assert_eq!(zen_ccd_celsius(u32::MAX), None, "PCI error pattern");
        // Upper bits are not part of the value.
        assert_eq!(zen_ccd_celsius(0xFFFF_0000 | 0x800 | 714), Some(40.25));
    }

    #[test]
    fn ccd_layouts() {
        let v = zen_ccd_layout(0x19, 0x21).unwrap();
        assert!(v.verified_on_hardware);
        assert_eq!(v.ccd_address(0), 0x0005_9954);
        assert_eq!(v.ccd_address(1), 0x0005_9958);
        assert_eq!(
            zen_ccd_layout(0x19, 0x61).unwrap().ccd_address(0),
            0x0005_9B08
        );
        assert_eq!(zen_ccd_layout(0x1A, 0x44).unwrap().ccd_offset, 0x308);
        assert_eq!(zen_ccd_layout(0x1A, 0x02).unwrap().max_ccds, 16);
        assert_eq!(zen_ccd_layout(0x17, 0x71).unwrap().ccd_offset, 0x154);
        assert!(zen_ccd_layout(0x19, 0x30).is_none());
        assert!(zen_ccd_layout(0x15, 0x60).is_none());
        // Only the 5900X's layout is verified.
        for (f, m) in [(0x17, 0x71), (0x19, 0x61), (0x1A, 0x44), (0x19, 0x50)] {
            assert!(!zen_ccd_layout(f, m).unwrap().verified_on_hardware);
        }
        assert!(is_zen_family(0x19) && is_zen_family(0x1A) && !is_zen_family(0x16));
    }

    #[test]
    fn tctl_offsets() {
        assert_eq!(
            zen_tctl_offset(0x17, "AMD Ryzen 7 1800X Eight-Core Processor"),
            Some(20.0)
        );
        assert_eq!(
            zen_tctl_offset(0x17, "AMD Ryzen 7 2700X Eight-Core Processor"),
            Some(10.0)
        );
        assert_eq!(
            zen_tctl_offset(0x17, "AMD Ryzen Threadripper 2990WX 32-Core Processor"),
            Some(27.0)
        );
        assert_eq!(
            zen_tctl_offset(0x19, "AMD Ryzen 9 5900X 12-Core Processor"),
            None
        );
        // 2700 (non-X) has no offset; family must match too.
        assert_eq!(
            zen_tctl_offset(0x17, "AMD Ryzen 7 2700 Eight-Core Processor"),
            None
        );
        assert_eq!(zen_tctl_offset(0x19, "AMD Ryzen 7 1800X"), None);
    }

    #[test]
    fn rapl() {
        // AMD Zen 3 RAPL_PWR_UNIT = 0x000A1003: ESU = 0x10 → 1/65536 J (15.26 µJ).
        assert_eq!(rapl_energy_unit_joules(0x000A_1003), 1.0 / 65536.0);
        // Intel typical 0x000A0E03: ESU = 0x0E → 61.04 µJ.
        assert_eq!(rapl_energy_unit_joules(0x000A_0E03), 1.0 / 16384.0);
        // 65536 counts in 1 s at 1/65536 J = 1 W.
        assert_eq!(
            rapl_watts(1000, 1000 + 65536, 1.0 / 65536.0, 1_000_000_000),
            Some(1.0)
        );
        // Across the 32-bit wrap; upper bits of the MSR are ignored.
        assert_eq!(energy_delta(0xFFFF_FFF0, 0x10), 0x20);
        assert_eq!(
            energy_delta(0xABCD_0000_FFFF_FFF0, 0x1234_0000_0000_0010),
            0x20
        );
        assert_eq!(rapl_watts(0, 10, 1.0, 0), None);
        // 60 W over 250 ms = 15 J = 983040 counts.
        let w = rapl_watts(5, 5 + 983_040, 1.0 / 65536.0, 250_000_000).unwrap();
        assert!((w - 60.0).abs() < 1e-9);
    }

    #[test]
    fn intel_decoding() {
        // IA32_TEMPERATURE_TARGET = 0x00640000 → TjMax 100 °C; with a TCC offset in 29:24 it stays 100.
        assert_eq!(intel_tjmax(0x0064_0000), Some(100.0));
        assert_eq!(intel_tjmax(0x0A64_0000), Some(100.0));
        assert_eq!(intel_tjmax(0x0069_0A00), Some(105.0));
        assert_eq!(intel_tjmax(0), None);
        // IA32_THERM_STATUS = 0x883C0000: valid, readout 0x3C = 60 → 40 °C at TjMax 100.
        assert_eq!(intel_core_celsius(0x883C_0000, 100.0), Some(40.0));
        assert_eq!(intel_core_celsius(0x083C_0000, 100.0), None, "not valid");
        // Package: readout 0x37 = 55 → 45 °C at TjMax 100; status bits below 16 ignored.
        assert_eq!(intel_package_celsius(0x8837_0AAA, 100.0), 45.0);
    }

    #[test]
    fn plausibility() {
        assert!(plausible_cpu_celsius(45.0));
        assert!(!plausible_cpu_celsius(-49.0));
        assert!(!plausible_cpu_celsius(206.875));
        assert!(!plausible_cpu_celsius(f64::NAN));
    }
}
