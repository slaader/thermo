//! Mirror of `SignalRequest` / `SignalReply` in `Sources/ThermoCore/RemoteProcessControl.swift` and
//! `ProcessAction` in `Sources/ThermoCore/ProcessControl.swift` (the "signal" request, since Mac 0.17).
//!
//! Another of the user's computers asks this one to quit or force quit one process. The asked host
//! decides everything itself (`thermo_core::process_control::decide`); the request carries only the
//! PID, the start time the asking host saw and the action.

use crate::util::has_control;
use crate::WireError;
use serde::{Deserialize, Serialize};

/// Swift `ProcessAction` raw values: what the process menu may do to a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProcessAction {
    /// Asks the process to end (Mac: SIGTERM / Quit in the Dock; Windows: WM_CLOSE to its windows).
    Quit,
    /// Ends it at once (Mac: SIGKILL; Windows: TerminateProcess).
    ForceQuit,
    /// Stops it where it is (Mac: SIGSTOP; Windows: NtSuspendProcess).
    Suspend,
    /// Lets a suspended process run again (Mac: SIGCONT; Windows: NtResumeProcess).
    Resume,
}

impl ProcessAction {
    pub const ALL: [ProcessAction; 4] = [
        ProcessAction::Quit,
        ProcessAction::ForceQuit,
        ProcessAction::Suspend,
        ProcessAction::Resume,
    ];
    /// Only these may be asked for by another computer (Swift `RemoteProcessControl.actions`):
    /// the asking host cannot see whether a remote process is suspended.
    pub const REMOTE: [ProcessAction; 2] = [ProcessAction::Quit, ProcessAction::ForceQuit];

    pub fn raw(self) -> &'static str {
        match self {
            ProcessAction::Quit => "quit",
            ProcessAction::ForceQuit => "forceQuit",
            ProcessAction::Suspend => "suspend",
            ProcessAction::Resume => "resume",
        }
    }
    pub fn from_raw(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.raw() == s)
    }
    pub fn remote(self) -> bool {
        Self::REMOTE.contains(&self)
    }
}

/// Swift `SignalRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalRequest {
    pub pid: i64,
    /// Start time in µs since 1970, as in `OwnerIdentity.birth`.
    pub birth: u64,
    /// A [`ProcessAction`] raw value; only [`ProcessAction::REMOTE`] are accepted.
    pub action: String,
}

impl SignalRequest {
    pub fn new(pid: i64, birth: u64, action: ProcessAction) -> Self {
        SignalRequest {
            pid,
            birth,
            action: action.raw().into(),
        }
    }
    /// Swift `validate()`: PID 2…Int32.max, a known start time (bit 63 clear), a remote action.
    pub fn validate(&self) -> Result<(), WireError> {
        let ok = (2..=i32::MAX as i64).contains(&self.pid)
            && self.birth > 0
            && self.birth >> 63 == 0
            && self.action.len() <= 16
            && ProcessAction::from_raw(&self.action).is_some_and(ProcessAction::remote);
        if ok {
            Ok(())
        } else {
            Err(WireError::Invalid)
        }
    }
    pub fn known_action(&self) -> Option<ProcessAction> {
        ProcessAction::from_raw(&self.action)
    }
}

/// Swift `SignalReply.State` raw values, plus [`SignalState::NoWindow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalState {
    /// The quit request or the signal was delivered.
    Sent,
    /// No process with that PID and start time any more.
    Gone,
    /// The process belongs to another user (root / SYSTEM / another account).
    NotOwned,
    /// One the operating system needs, or Thermo itself.
    Refused,
    /// "Let my other computers quit my processes here" is off there (the default).
    Disabled,
    /// Too many requests just now.
    Busy,
    Failed,
    /// Thermo for Windows only (since build 121, not in the Swift enum): a polite quit found no window
    /// of the process to close. Nothing was done; Force Quit ends it. A Mac decodes it as an unknown
    /// state and shows `message`, exactly as `SignalReply.state` is designed for newer states.
    NoWindow,
}

impl SignalState {
    /// The Swift `SignalReply.State.allCases` order, then the Windows extension.
    pub const ALL: [SignalState; 8] = [
        SignalState::Sent,
        SignalState::Gone,
        SignalState::NotOwned,
        SignalState::Refused,
        SignalState::Disabled,
        SignalState::Busy,
        SignalState::Failed,
        SignalState::NoWindow,
    ];
    pub fn raw(self) -> &'static str {
        match self {
            SignalState::Sent => "sent",
            SignalState::Gone => "gone",
            SignalState::NotOwned => "notOwned",
            SignalState::Refused => "refused",
            SignalState::Disabled => "disabled",
            SignalState::Busy => "busy",
            SignalState::Failed => "failed",
            SignalState::NoWindow => "noWindow",
        }
    }
    pub fn from_raw(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|x| x.raw() == s)
    }
}

/// Swift `SignalReply`. `state` stays a string so a newer state still decodes (shown through `message`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalReply {
    pub state: String,
    /// The process name as the asked host sees it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

fn prefix(s: Option<String>, n: usize) -> Option<String> {
    s.map(|s| s.chars().take(n).collect())
}

impl SignalReply {
    /// Swift `init(state:name:message:)`: name ≤ 64, message ≤ 300 characters.
    pub fn new(state: SignalState, name: Option<String>, message: Option<String>) -> Self {
        SignalReply {
            state: state.raw().into(),
            name: prefix(name, 64),
            message: prefix(message, 300),
        }
    }
    pub fn of(state: SignalState) -> Self {
        Self::new(state, None, None)
    }
    pub fn known(&self) -> Option<SignalState> {
        SignalState::from_raw(&self.state)
    }
    /// Swift `validate()`: state 1–32 bytes, name ≤ 256, message ≤ 1200, no control characters.
    pub fn validate(&self) -> Result<(), WireError> {
        let clean = |s: Option<&String>, limit: usize| {
            s.is_none_or(|s| s.len() <= limit && !has_control(s))
        };
        let ok = !self.state.is_empty()
            && clean(Some(&self.state), 32)
            && clean(self.name.as_ref(), 256)
            && clean(self.message.as_ref(), 1200);
        if ok {
            Ok(())
        } else {
            Err(WireError::Invalid)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIRTH: u64 = 1_763_000_000_123_456;

    #[test]
    fn request_bounds_match_swift() {
        assert!(SignalRequest::new(4242, BIRTH, ProcessAction::Quit)
            .validate()
            .is_ok());
        assert!(SignalRequest::new(4242, BIRTH, ProcessAction::ForceQuit)
            .validate()
            .is_ok());
        // Suspend and resume stay local; PID 0/1 and unknown start times are never accepted.
        for bad in [
            SignalRequest::new(4242, BIRTH, ProcessAction::Suspend),
            SignalRequest::new(4242, BIRTH, ProcessAction::Resume),
            SignalRequest::new(1, BIRTH, ProcessAction::Quit),
            SignalRequest::new(0, BIRTH, ProcessAction::Quit),
            SignalRequest::new(i32::MAX as i64 + 1, BIRTH, ProcessAction::Quit),
            SignalRequest::new(4242, 0, ProcessAction::Quit),
            SignalRequest::new(4242, 7 | (1 << 63), ProcessAction::Quit),
            SignalRequest {
                pid: 4242,
                birth: BIRTH,
                action: "kill -9".into(),
            },
        ] {
            assert_eq!(bad.validate(), Err(WireError::Invalid), "{bad:?}");
        }
    }

    #[test]
    fn reply_bounds_and_unknown_states() {
        assert!(
            SignalReply::new(SignalState::Sent, Some("notepad.exe".into()), None)
                .validate()
                .is_ok()
        );
        assert!(
            SignalReply::new(SignalState::Failed, None, Some("a\nb".into()))
                .validate()
                .is_err()
        );
        let future: SignalReply =
            serde_json::from_str(r#"{"state":"later","message":"newer Thermo"}"#).unwrap();
        assert_eq!(future.known(), None);
        assert!(future.validate().is_ok());
        // The constructor truncates like Swift's prefix(64) / prefix(300) (characters, not bytes).
        let long = SignalReply::new(
            SignalState::Sent,
            Some("š".repeat(100)),
            Some("x".repeat(400)),
        );
        assert_eq!(long.name.as_ref().unwrap().chars().count(), 64);
        assert_eq!(long.message.as_ref().unwrap().len(), 300);
        assert!(long.validate().is_ok());
        let encoded = serde_json::to_string(&SignalReply::of(SignalState::NoWindow)).unwrap();
        assert_eq!(encoded, r#"{"state":"noWindow"}"#);
    }
}
