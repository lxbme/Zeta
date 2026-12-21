use crate::{Batch, Cursor, LearningStore, Meta, Page, Receipt, Snapshot, StoreResult};

pub struct VolatileStore {
    snapshot: Snapshot,
}

impl VolatileStore {
    pub fn new() -> StoreResult<Self> {
        Ok(Self {
            snapshot: Snapshot::from_rows(Meta::fresh()?, None, [])?,
        })
    }
}

impl LearningStore for VolatileStore {
    fn load(&mut self) -> StoreResult<Snapshot> {
        Ok(self.snapshot.clone())
    }

    fn apply(&mut self, batch: &Batch) -> StoreResult<Receipt> {
        self.snapshot = self.snapshot.updated(batch)?;
        Ok(self.snapshot.meta().receipt())
    }

    fn export(&mut self, cursor: &Cursor, limit: usize) -> StoreResult<Page> {
        self.snapshot.export(cursor, limit)
    }

    fn flush(&mut self) -> StoreResult<()> {
        Ok(())
    }
}
