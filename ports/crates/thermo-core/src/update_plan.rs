//! The update center (Mac 0.16): `Sources/ThermoCore/UpdatePlan.swift`.
//!
//! One line for this computer and one per paired host, with its Thermo version and whether it is behind
//! the build this computer's feed offers. Every platform has its own feed (macOS at the feed root,
//! `windows/`, later `linux/`), so a build is compared only with a host of the same platform; any other
//! host "checks its own feed" and is offered but not ticked.

use crate::remote_update;

/// Swift `HostPlatform`: which operating system a paired host runs, from `HostInfo.os`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPlatform {
    Mac,
    Windows,
    Linux,
    Other,
    Unknown,
}

impl HostPlatform {
    /// A Mac sends `ProcessInfo.operatingSystemVersionString` ("Version 27.2 (Build 26C55)"); the ports
    /// send their own wording ("Windows 11 Pro 24H2 (OS build 26100.4061)").
    pub fn classify(os: Option<&str>) -> HostPlatform {
        let Some(os) = os.map(str::trim).filter(|s| !s.is_empty()) else {
            return HostPlatform::Unknown;
        };
        if os.starts_with("Version ") || os.starts_with("macOS") {
            return HostPlatform::Mac;
        }
        let lower = os.to_lowercase();
        if lower.contains("windows") {
            HostPlatform::Windows
        } else if lower.contains("linux") {
            HostPlatform::Linux
        } else {
            HostPlatform::Other
        }
    }
    /// The platform this code is built for.
    pub fn this() -> HostPlatform {
        if cfg!(windows) {
            HostPlatform::Windows
        } else if cfg!(target_os = "macos") {
            HostPlatform::Mac
        } else if cfg!(target_os = "linux") {
            HostPlatform::Linux
        } else {
            HostPlatform::Other
        }
    }
    pub fn raw(self) -> &'static str {
        match self {
            HostPlatform::Mac => "mac",
            HostPlatform::Windows => "windows",
            HostPlatform::Linux => "linux",
            HostPlatform::Other => "other",
            HostPlatform::Unknown => "unknown",
        }
    }
}

/// Swift `UpdateCandidate.Status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Older than the build this computer's feed offers. Ticked by default.
    Available,
    /// Same as or newer than the feed build. Nothing to do; not selectable.
    UpToDate,
    /// Can be asked, but this computer cannot tell whether it needs an update (another platform with
    /// its own feed, or this computer's own check failed). Not ticked by default.
    Unknown,
    /// Thermo older than [`remote_update::MINIMUM_BUILD`]: drops the connection on the request.
    TooOld,
    /// Not connected right now.
    Offline,
    /// This computer only: the feed offers something it will not install, the check failed, or
    /// updates are not configured ([`Candidate::note`] says which).
    Blocked,
}

impl Status {
    pub fn raw(self) -> &'static str {
        match self {
            Status::Available => "available",
            Status::UpToDate => "upToDate",
            Status::Unknown => "unknown",
            Status::TooOld => "tooOld",
            Status::Offline => "offline",
            Status::Blocked => "blocked",
        }
    }
}

/// Swift `UpdateCandidate`: one line of the update center.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub id: String,
    pub name: String,
    pub is_local: bool,
    pub platform: HostPlatform,
    pub version: Option<String>,
    pub build: Option<i64>,
    pub status: Status,
    pub note: Option<String>,
}

impl Candidate {
    pub fn selectable(&self) -> bool {
        matches!(self.status, Status::Available | Status::Unknown)
    }
    pub fn preselected(&self) -> bool {
        self.status == Status::Available
    }
    /// "0.15.3 (build 117)", or None when the host never said.
    pub fn installed(&self) -> Option<String> {
        match (&self.version, self.build) {
            (Some(v), Some(b)) => Some(format!("{v} (build {b})")),
            (Some(v), None) => Some(v.clone()),
            (None, Some(b)) => Some(format!("build {b}")),
            (None, None) => None,
        }
    }
}

/// Swift `UpdatePlan.Peer`: what is known about a paired host when the center opens.
#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    pub id: String,
    pub name: String,
    /// A snapshot arrived recently (the connection is up).
    pub online: bool,
    /// `HostInfo.os` from its last snapshot.
    pub os: Option<String>,
    /// From the connection's `ready` reply; None = not reported (older than 0.7) or never connected.
    pub version: Option<String>,
    pub build: Option<i64>,
}

/// Swift `UpdatePlan.LocalCheck`: this computer's own feed check.
#[derive(Debug, Clone, PartialEq)]
pub enum LocalCheck {
    Available {
        feed_build: i64,
    },
    UpToDate {
        feed_build: i64,
    },
    /// The feed was read but offers nothing this computer installs (quarantined, stale, …).
    Refused {
        feed_build: i64,
        reason: String,
    },
    Failed(String),
    Unconfigured,
}

impl LocalCheck {
    pub fn feed_build(&self) -> Option<i64> {
        match self {
            LocalCheck::Available { feed_build }
            | LocalCheck::UpToDate { feed_build }
            | LocalCheck::Refused { feed_build, .. } => Some(*feed_build),
            _ => None,
        }
    }
}

/// This computer's line (`platform` = the platform this code runs on).
pub fn local(
    id: &str,
    name: &str,
    version: Option<String>,
    build: Option<i64>,
    check: &LocalCheck,
    platform: HostPlatform,
) -> Candidate {
    let (status, note) = match check {
        LocalCheck::Available { .. } => (Status::Available, None),
        LocalCheck::UpToDate { .. } => (Status::UpToDate, None),
        LocalCheck::Refused { reason, .. } => (Status::Blocked, Some(reason.clone())),
        LocalCheck::Failed(reason) => (Status::Blocked, Some(reason.clone())),
        LocalCheck::Unconfigured => (Status::Blocked, None),
    };
    Candidate {
        id: id.into(),
        name: name.into(),
        is_local: true,
        platform,
        version,
        build,
        status,
        note,
    }
}

/// A paired host's line. `feed_build` (None when this computer's check failed) is compared only with
/// a host of `local_platform`: every other platform reads its own feed.
pub fn peer(p: &Peer, feed_build: Option<i64>, local_platform: HostPlatform) -> Candidate {
    let platform = HostPlatform::classify(p.os.as_deref());
    let line = |status| Candidate {
        id: p.id.clone(),
        name: p.name.clone(),
        is_local: false,
        platform,
        version: p.version.clone(),
        build: p.build,
        status,
        note: None,
    };
    if !p.online {
        return line(Status::Offline);
    }
    // Connected without a build in `ready`: older than 0.7, so certainly older than the request.
    if remote_update::supported(p.build) != Some(true) {
        return line(Status::TooOld);
    }
    match (platform == local_platform, feed_build, p.build) {
        (true, Some(feed), Some(build)) => line(if build < feed {
            Status::Available
        } else {
            Status::UpToDate
        }),
        _ => line(Status::Unknown),
    }
}

/// This computer first, then every paired host.
pub fn candidates(local: Candidate, peers: &[Peer], feed_build: Option<i64>) -> Vec<Candidate> {
    let platform = local.platform;
    std::iter::once(local)
        .chain(peers.iter().map(|p| peer(p, feed_build, platform)))
        .collect()
}

/// Swift `UpdatePlan.Action`: the update button's wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Nothing ticked: the button is disabled.
    None,
    /// One line ticked.
    Update,
    /// Every host that needs an update is ticked (with or without optional extras), or, when none
    /// needs one, every line that can be ticked.
    UpdateAll(usize),
    /// Some of them are left out.
    UpdateSelected(usize),
}

pub fn action(lines: &[Candidate], is_selected: impl Fn(&Candidate) -> bool) -> Action {
    let chosen = lines
        .iter()
        .filter(|c| c.selectable() && is_selected(c))
        .count();
    match chosen {
        0 => return Action::None,
        1 => return Action::Update,
        _ => {}
    }
    let needed: Vec<&Candidate> = lines
        .iter()
        .filter(|c| c.status == Status::Available)
        .collect();
    let pool: Vec<&Candidate> = if needed.is_empty() {
        lines.iter().filter(|c| c.selectable()).collect()
    } else {
        needed
    };
    if pool.iter().all(|c| is_selected(c)) {
        Action::UpdateAll(chosen)
    } else {
        Action::UpdateSelected(chosen)
    }
}

/// Order of a round: every other host is asked first; this computer installs last because its own
/// restart ends the round (and closes the window that shows it).
pub fn order(chosen: &[Candidate]) -> (Vec<Candidate>, Option<Candidate>) {
    (
        chosen.iter().filter(|c| !c.is_local).cloned().collect(),
        chosen.iter().find(|c| c.is_local).cloned(),
    )
}

/// A host asked in this round has finished once it reconnects with a build newer than before.
pub fn finished(before: Option<i64>, now: Option<i64>) -> bool {
    matches!((before, now), (Some(b), Some(n)) if n > b)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC_OS: &str = "Version 27.2 (Build 26C55)";

    fn peer_line(id: &str, online: bool, os: Option<&str>, build: Option<i64>) -> Peer {
        Peer {
            id: id.into(),
            name: id.into(),
            online,
            os: os.map(str::to_string),
            version: build.map(|b| format!("0.{}.0", b - 100)),
            build,
        }
    }
    fn mac(id: &str, build: Option<i64>) -> Peer {
        peer_line(id, true, Some(MAC_OS), build)
    }

    #[test]
    fn platform_comes_from_the_snapshot_os_string() {
        assert_eq!(HostPlatform::classify(Some(MAC_OS)), HostPlatform::Mac);
        assert_eq!(
            HostPlatform::classify(Some("Windows 11 Pro 24H2 (OS build 26100.4061)")),
            HostPlatform::Windows
        );
        assert_eq!(
            HostPlatform::classify(Some("Ubuntu 24.04 LTS (Linux 6.8.0)")),
            HostPlatform::Linux
        );
        assert_eq!(
            HostPlatform::classify(Some("FreeBSD 14")),
            HostPlatform::Other
        );
        assert_eq!(HostPlatform::classify(None), HostPlatform::Unknown);
        assert_eq!(HostPlatform::classify(Some("  ")), HostPlatform::Unknown);
    }

    /// The Swift UpdatePlanTests, from a Mac (behaviour must be identical there).
    #[test]
    fn same_platform_hosts_are_compared_with_the_feed() {
        let m = HostPlatform::Mac;
        let behind = peer(&mac("a", Some(117)), Some(118), m);
        assert_eq!(behind.status, Status::Available);
        assert!(behind.selectable() && behind.preselected());
        assert_eq!(
            peer(&mac("b", Some(118)), Some(118), m).status,
            Status::UpToDate
        );
        assert_eq!(
            peer(&mac("c", Some(119)), Some(118), m).status,
            Status::UpToDate
        );
        assert_eq!(
            peer(&mac("old", Some(112)), Some(118), m).status,
            Status::TooOld
        );
        assert_eq!(
            peer(&mac("older", None), Some(118), m).status,
            Status::TooOld
        );
        let off = peer(
            &peer_line("off", false, Some(MAC_OS), Some(117)),
            Some(118),
            m,
        );
        assert_eq!(off.status, Status::Offline);
        assert!(!off.selectable());
        assert_eq!(off.installed().as_deref(), Some("0.17.0 (build 117)"));
        let win = peer(
            &peer_line("win", true, Some("Windows 11 Pro"), Some(116)),
            Some(118),
            m,
        );
        assert_eq!(win.status, Status::Unknown);
        assert!(win.selectable() && !win.preselected());
        assert_eq!(
            peer(&mac("mac", Some(117)), None, m).status,
            Status::Unknown
        );
        assert_eq!(
            peer(&peer_line("new", true, None, Some(117)), Some(118), m).status,
            Status::Unknown
        );
    }

    /// From Windows the roles swap: a Mac reads the macOS feed (its builds may differ from windows/),
    /// so it "checks its own feed"; another Windows host is compared.
    #[test]
    fn from_windows_a_mac_checks_its_own_feed() {
        let pc = local(
            "pc",
            "win",
            Some("0.17.1".into()),
            Some(120),
            &LocalCheck::Available { feed_build: 121 },
            HostPlatform::Windows,
        );
        let all = candidates(
            pc,
            &[
                mac("studio", Some(119)),
                peer_line("gaming", true, Some("Windows 11 Pro"), Some(120)),
                peer_line("lab", true, Some("Windows 11 Pro"), Some(121)),
                peer_line("old", true, Some("Windows 11 Pro"), Some(100)),
            ],
            Some(121),
        );
        assert_eq!(
            all.iter().map(|c| c.status).collect::<Vec<_>>(),
            [
                Status::Available,
                Status::Unknown,
                Status::Available,
                Status::UpToDate,
                Status::TooOld
            ]
        );
        assert!(all[0].is_local && !all[1].is_local);
        assert_eq!(all[1].platform, HostPlatform::Mac);
    }

    #[test]
    fn this_computer_follows_its_own_check() {
        let l = |c: LocalCheck| local("me", "win", None, Some(120), &c, HostPlatform::Windows);
        assert_eq!(
            l(LocalCheck::Available { feed_build: 121 }).status,
            Status::Available
        );
        assert_eq!(
            l(LocalCheck::UpToDate { feed_build: 120 }).status,
            Status::UpToDate
        );
        let refused = l(LocalCheck::Refused {
            feed_build: 121,
            reason: "quarantined".into(),
        });
        assert_eq!(refused.status, Status::Blocked);
        assert_eq!(refused.note.as_deref(), Some("quarantined"));
        assert!(!refused.selectable());
        assert_eq!(l(LocalCheck::Failed("x".into())).status, Status::Blocked);
        assert_eq!(l(LocalCheck::Unconfigured).status, Status::Blocked);
        assert_eq!(LocalCheck::Failed("x".into()).feed_build(), None);
        assert_eq!(
            LocalCheck::Refused {
                feed_build: 119,
                reason: "x".into()
            }
            .feed_build(),
            Some(119)
        );
    }

    #[test]
    fn button_wording() {
        let w = HostPlatform::Windows;
        let me = local(
            "me",
            "win",
            None,
            Some(120),
            &LocalCheck::Available { feed_build: 121 },
            w,
        );
        let other = peer(
            &peer_line("pc2", true, Some("Windows 11"), Some(120)),
            Some(121),
            w,
        );
        let studio = peer(&mac("studio", Some(119)), Some(121), w);
        let old = peer(
            &peer_line("old", true, Some("Windows 11"), Some(108)),
            Some(121),
            w,
        );
        let lines = vec![me, other, studio, old];
        let act = |ids: &[&str]| action(&lines, |c| ids.contains(&c.id.as_str()));
        assert_eq!(act(&[]), Action::None);
        assert_eq!(act(&["me"]), Action::Update);
        assert_eq!(act(&["me", "pc2"]), Action::UpdateAll(2));
        assert_eq!(act(&["me", "pc2", "studio"]), Action::UpdateAll(3));
        assert_eq!(act(&["pc2", "studio"]), Action::UpdateSelected(2));
        assert_eq!(act(&["me", "old"]), Action::Update);
        let current = vec![
            local(
                "me",
                "s",
                None,
                Some(121),
                &LocalCheck::UpToDate { feed_build: 121 },
                w,
            ),
            studio_line(),
            peer(
                &peer_line("lin", true, Some("Linux"), Some(121)),
                Some(121),
                w,
            ),
        ];
        assert_eq!(action(&current, |c| c.id == "studio"), Action::Update);
        assert_eq!(action(&current, |_| true), Action::UpdateAll(2));
    }
    fn studio_line() -> Candidate {
        peer(&mac("studio", Some(119)), Some(121), HostPlatform::Windows)
    }

    #[test]
    fn this_computer_is_updated_last_and_finishes_on_a_newer_build() {
        let me = local(
            "me",
            "win",
            None,
            Some(120),
            &LocalCheck::Available { feed_build: 121 },
            HostPlatform::Windows,
        );
        let a = studio_line();
        let (remote, l) = order(&[a.clone(), me, a]);
        assert_eq!(remote.len(), 2);
        assert_eq!(l.unwrap().id, "me");
        assert!(order(&remote).1.is_none());
        assert!(finished(Some(117), Some(118)));
        assert!(!finished(Some(117), Some(117)));
        assert!(!finished(Some(117), None));
        assert!(!finished(None, Some(118)));
    }
}
