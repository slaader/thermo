//! Mirror of `Sources/ThermoCore/RemoteUpdate.swift` (the "update" reply, since 0.14).

use crate::util::has_control;
use crate::WireError;
use serde::{Deserialize, Serialize};

/// Swift `UpdateReply.State` raw values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateState {
    Started,
    UpToDate,
    Busy,
    Refused,
    Disabled,
    Unconfigured,
    Failed,
}

impl UpdateState {
    pub const ALL: [UpdateState; 7] = [
        UpdateState::Started,
        UpdateState::UpToDate,
        UpdateState::Busy,
        UpdateState::Refused,
        UpdateState::Disabled,
        UpdateState::Unconfigured,
        UpdateState::Failed,
    ];
    pub fn raw(self) -> &'static str {
        match self {
            UpdateState::Started => "started",
            UpdateState::UpToDate => "upToDate",
            UpdateState::Busy => "busy",
            UpdateState::Refused => "refused",
            UpdateState::Disabled => "disabled",
            UpdateState::Unconfigured => "unconfigured",
            UpdateState::Failed => "failed",
        }
    }
    pub fn from_raw(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|x| x.raw() == s)
    }
}

/// Swift `UpdateReply`. `state` stays a string so an unknown state from a newer peer still decodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateReply {
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_build: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offered: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

fn prefix(s: Option<String>, n: usize) -> Option<String> {
    s.map(|s| s.chars().take(n).collect())
}

impl UpdateReply {
    /// Swift `init(state:…)`: version ≤ 32, offered ≤ 64, message ≤ 300 characters.
    pub fn new(
        state: UpdateState,
        installed_version: Option<String>,
        installed_build: Option<i64>,
        offered: Option<String>,
        message: Option<String>,
    ) -> Self {
        UpdateReply {
            state: state.raw().into(),
            installed_version: prefix(installed_version, 32),
            installed_build,
            offered: prefix(offered, 64),
            message: prefix(message, 300),
        }
    }
    pub fn known(&self) -> Option<UpdateState> {
        UpdateState::from_raw(&self.state)
    }
    pub fn validate(&self) -> Result<(), WireError> {
        let clean = |s: &Option<String>, limit: usize| {
            s.as_ref()
                .is_none_or(|s| s.len() <= limit && !has_control(s))
        };
        let ok = !self.state.is_empty()
            && clean(&Some(self.state.clone()), 32)
            && clean(&self.installed_version, 64)
            && clean(&self.offered, 128)
            && clean(&self.message, 1200)
            && self
                .installed_build
                .is_none_or(|b| (0..=10_000_000).contains(&b));
        if ok {
            Ok(())
        } else {
            Err(WireError::Invalid)
        }
    }
}
