pub mod client;
pub mod privacy;
pub mod prompt;

pub use client::{LlmClient, LlmError, LlmOutcome};
pub use privacy::{PrivacyDecision, PrivacyGuard};
