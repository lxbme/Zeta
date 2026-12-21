//! Personal lexical aggregates shared by offline learning backends.
mod key;
mod learning;
mod mining;
mod service;
mod snapshot;
mod sqlite;
mod store;
mod syllables;
mod sync;
mod transfer;
mod view;
mod volatile;
mod writer;

pub use key::{KeyError, Lang, LexemeKey};
pub use learning::{
    CollectSkip, Delta, EventId, Learner, LearningEvent, LearningSpan, LearningView, LegacyCount,
};
pub use mining::{MiningJob, MiningResult};
pub use service::{ApplyState, PersonalService, SaveTicket, ServiceOptions, ServiceStatus};
pub use snapshot::{Snapshot, utc_day};
pub use sqlite::{SqliteStore, StoreConfig, open_store};
pub use store::*;
pub use syllables::{SYLLABLES, SyllableId};
pub use sync::{Exchange, Reply, SyncError, SyncResult, SyncTransport};
pub use transfer::{TransferReport, copy_verified, copy_verified_with_limit};
pub use view::{EmptyView, PersonalHit, PersonalView, SnapshotId};
pub use volatile::VolatileStore;
