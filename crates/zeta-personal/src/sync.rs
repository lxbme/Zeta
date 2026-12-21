//! Protocol shape for offline contract tests. The library provides no
//! transport implementation, coordinator, upload queue or network client.
use thiserror::Error;

use crate::{PAGE_MAJOR, PAGE_MINOR, Page, Receipt};

const VERSION: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SyncError {
    #[error("transport timed out")]
    Timeout,
    #[error("subscription inactive")]
    Unsubscribed,
    #[error("unrecognized acknowledgement")]
    InvalidReply,
    #[error("local version has changed")]
    Stale,
}

pub type SyncResult<T> = Result<T, SyncError>;

pub trait SyncTransport: Send {
    fn exchange(&mut self, request: Exchange) -> SyncResult<Reply>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exchange {
    pub version: u16,
    pub request_id: u64,
    pub local: Receipt,
}

impl Exchange {
    pub fn new(request_id: u64, local: Receipt) -> Self {
        Self {
            version: VERSION,
            request_id,
            local,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub version: u16,
    pub request_id: u64,
    pub acknowledged: Receipt,
    pub page: Page,
}

impl Reply {
    /// Check an acknowledgement against the outstanding request and current
    /// local revision. The remote page remains untrusted even after success.
    pub fn check_ack(&self, sent: &Exchange, current: Receipt) -> SyncResult<()> {
        if sent.version != VERSION
            || self.version != VERSION
            || self.request_id != sent.request_id
            || self.acknowledged != sent.local
            || (self.page.major, self.page.minor) != (PAGE_MAJOR, PAGE_MINOR)
        {
            return Err(SyncError::InvalidReply);
        }
        if current != sent.local {
            return Err(SyncError::Stale);
        }
        Ok(())
    }
}
