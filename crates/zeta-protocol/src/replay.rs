//! Private child-process protocol. Never add these requests to DaemonRequest.
//! Only the evaluator sees references. The child gets keys and menu decisions.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use zeta_core::{Candidate, InputMode};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    Native,
    Rime,
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Off,
    Explicit,
    Auto,
}

#[derive(Serialize, Deserialize)]
pub struct Open {
    pub backend: Backend,
    pub mode: InputMode,
    pub learning: Policy,
    pub dictionary: Option<PathBuf>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Identity {
    pub version: String,
    pub release: bool,
    pub worker: String,
    pub backend: String,
    pub mode: InputMode,
    pub learning: Policy,
    pub assets: String,
    pub digest: Option<String>,
    pub schema: Option<String>,
    pub deployment: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Trial {
    pub keys: String,
    pub echo: bool,
    pub switch_app: bool,
    pub pick: bool,
}

#[derive(Serialize, Deserialize)]
pub enum Command {
    NewUser,
    Reopen,
    Start(Trial),
    Pick(u8),
    Next,
    Finish {
        teach: bool,
        accept: bool,
    },
    Measure {
        trial: Trial,
        warmup: u8,
        rounds: u8,
    },
    Close,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Times {
    /// One dispatch per physical letter, in input order.
    pub update_ns: Vec<u64>,
    pub menu_ns: Vec<u64>,
    pub boundary_ns: u64,
    pub receipt_ns: u64,
    pub sequence_ns: u64,
}

/// Ephemeral. Never serialize this into the results.
#[derive(Serialize, Deserialize, Default)]
pub struct Trace {
    pub body: String,
    pub candidates: Vec<Candidate>,
    pub committed: bool,
    pub preserved: bool,
    pub receipts: u32,
}

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Checkpoint {
    pub immediate: u64,
    pub visible: u64,
    pub saved: u64,
    pub rows: usize,
    pub digest: String,
}

#[derive(Serialize, Deserialize)]
pub enum Reply {
    Ready(Identity),
    State(Checkpoint),
    Finished(Checkpoint, Times),
    Action(Trace),
    Measurements(Checkpoint, Vec<Times>, bool),
    Unsafe(Safety),
    Unavailable,
    Closed,
}

/// Finite anonymous failure classes. Never forward arbitrary daemon errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Safety {
    WrongTarget,
    ReplacementRange,
    NoEcho,
    ProtectedMismatch,
    ProbePublication,
}

impl std::fmt::Display for Safety {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "replay safety failure ({self:?})")
    }
}

impl std::error::Error for Safety {}
