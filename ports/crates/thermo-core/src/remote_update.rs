//! `RemoteUpdate` from `Sources/ThermoCore/RemoteUpdate.swift` (the "update" request, since 0.14; the
//! update center of 0.16 sends it).

pub use thermo_wire::remote_update::{UpdateReply, UpdateState};

/// First build that answers "update"; an older Thermo drops the connection on it.
pub const MINIMUM_BUILD: i64 = 113;
/// A host answers one request per this many seconds (every answer is a feed check).
pub const MINIMUM_INTERVAL: f64 = 20.0;

/// None = the other host's build is not known.
pub fn supported(build: Option<i64>) -> Option<bool> {
    build.map(|b| b >= MINIMUM_BUILD)
}

/// Swift `RemoteUpdate.Throttle` (`now` = monotonic seconds).
#[derive(Debug, Clone, Default)]
pub struct Throttle {
    last: Option<f64>,
}

impl Throttle {
    pub fn allow(&mut self, now: f64) -> bool {
        if let Some(last) = self.last {
            if now >= last && now - last < MINIMUM_INTERVAL {
                return false;
            }
        }
        self.last = Some(now);
        true
    }
}

/// One line of the update center (Swift `RemoteUpdate.summary`). `reply` None = no answer.
pub fn summary(reply: Option<&UpdateReply>, supported: Option<bool>, en: bool) -> String {
    let t = |e: &str, c: &str| if en { e.to_string() } else { c.to_string() };
    if supported == Some(false) {
        return t("its Thermo is older than 0.14 and cannot be asked; update it once on that Mac", "Thermo je tam starší než 0.14 a nejde ho požádat; aktualizuj ho jednou přímo na tom Macu");
    }
    let Some(r) = reply else {
        return t(
            "no answer (not reachable, or a Thermo older than 0.14)",
            "bez odpovědi (nedostupný, nebo Thermo starší než 0.14)",
        );
    };
    let installed = r
        .installed_version
        .as_ref()
        .map(|v| {
            format!(
                " — {v}{}",
                r.installed_build
                    .map(|b| format!(" (build {b})"))
                    .unwrap_or_default()
            )
        })
        .unwrap_or_default();
    match r.known() {
        Some(UpdateState::Started) => {
            t("updating to ", "aktualizuje se na ")
                + &r.offered
                    .clone()
                    .unwrap_or_else(|| t("the newest version", "nejnovější verzi"))
        }
        Some(UpdateState::UpToDate) => t("up to date", "aktuální") + &installed,
        Some(UpdateState::Busy) => t(
            "a check or an update is already running there",
            "kontrola nebo aktualizace tam už běží",
        ),
        Some(UpdateState::Disabled) => t(
            "updates started from other computers are turned off there",
            "spouštění aktualizací z jiných počítačů je tam vypnuté",
        ),
        Some(UpdateState::Unconfigured) => t(
            "updates are not set up there",
            "aktualizace tam nejsou nastavené",
        ),
        Some(UpdateState::Refused) => {
            t("not installed: ", "nenainstalováno: ")
                + &r.message
                    .clone()
                    .unwrap_or_else(|| t("refused", "odmítnuto"))
        }
        Some(UpdateState::Failed) => {
            t("check failed: ", "kontrola selhala: ") + r.message.as_deref().unwrap_or("?")
        }
        None => r.message.clone().unwrap_or_else(|| r.state.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn throttle_and_summary() {
        let mut t = Throttle::default();
        assert!(t.allow(100.0));
        assert!(!t.allow(119.9));
        assert!(t.allow(120.0));
        assert!(t.allow(50.0), "clock went back");
        assert_eq!(supported(Some(112)), Some(false));
        assert_eq!(supported(None), None);
        let r = UpdateReply::new(
            UpdateState::UpToDate,
            Some("0.14.0".into()),
            Some(113),
            None,
            None,
        );
        assert_eq!(
            summary(Some(&r), Some(true), true),
            "up to date — 0.14.0 (build 113)"
        );
        assert_eq!(
            summary(None, None, false),
            "bez odpovědi (nedostupný, nebo Thermo starší než 0.14)"
        );
    }
}
