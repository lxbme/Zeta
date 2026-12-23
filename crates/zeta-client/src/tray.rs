//! Shared tray commands. No input session or editor state is required.
use crate::channel::Channel;
use std::path::PathBuf;
use zeta_protocol::{DaemonRequest, DaemonResponse, RuntimeConfigPatch};
use zeta_types::{InputMode, SemanticApplyMode};

pub enum TrayAction {
    InputMode(InputMode),
    Semantic(Option<SemanticApplyMode>),
    Reload,
}

impl From<TrayAction> for DaemonRequest {
    fn from(action: TrayAction) -> Self {
        let mut patch = RuntimeConfigPatch::default();
        match action {
            TrayAction::InputMode(mode) => patch.input_mode = Some(mode),
            TrayAction::Semantic(mode) => {
                patch.semantic_enabled = Some(mode.is_some());
                patch.semantic_apply_mode = mode;
            }
            TrayAction::Reload => return Self::ReloadConfig,
        }
        Self::UpdateRuntimeConfig {
            patch,
            persist: true,
        }
    }
}

pub struct TrayStatus {
    pub input_mode: InputMode,
    pub semantic_enabled: bool,
    pub semantic_apply_mode: SemanticApplyMode,
    pub llm_profile: String,
}

pub struct TrayClient(Channel);

impl TrayClient {
    pub fn new(endpoint: PathBuf) -> Self {
        Self(Channel::new(endpoint))
    }

    pub fn status(&mut self) -> Option<TrayStatus> {
        match self.0.request(&DaemonRequest::Status)? {
            DaemonResponse::Status {
                input_mode,
                semantic_enabled,
                semantic_apply_mode,
                llm_profile,
                ..
            } => Some(TrayStatus {
                input_mode,
                semantic_enabled,
                semantic_apply_mode,
                llm_profile,
            }),
            _ => None,
        }
    }

    pub fn apply(&mut self, action: TrayAction) {
        self.0.request(&action.into());
    }
}
