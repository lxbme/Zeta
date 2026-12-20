//! Personal lexical aggregates shared by offline learning backends.
mod snapshot;
mod store;
mod volatile;

pub use snapshot::{Snapshot, utc_day};
pub use store::*;
pub use volatile::VolatileStore;
