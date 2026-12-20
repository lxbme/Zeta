//! Personal lexical aggregates shared by offline learning backends.
mod snapshot;
mod sqlite;
mod store;
mod volatile;

pub use snapshot::{Snapshot, utc_day};
pub use sqlite::{SqliteStore, StoreConfig, open_store};
pub use store::*;
pub use volatile::VolatileStore;
