use crate::{
    Cursor, LearningStore, Mutation, PAGE_MAJOR, PAGE_MINOR, Receipt, StoreError, StoreResult,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferReport {
    pub source: Receipt,
    pub destination: Receipt,
    pub pages: u64,
    pub rows: usize,
}

/// Copy a quiescent store to a separate, newly created staging store.
///
/// Pause and drain the writer before calling. Discard the staging store on
/// any error, including a failed verification after its first commit. The
/// caller owns the candidate comparison with its bundle, switch and reopen.
pub fn copy_verified(
    src: &mut dyn LearningStore,
    empty: &mut dyn LearningStore,
) -> StoreResult<TransferReport> {
    copy_verified_with_limit(src, empty, 256)
}

/// Page through one immutable source version. A stale cursor requires starting
/// over. The limit bounds each page, while one atomic local batch holds the
/// complete checked image in memory. Follow the same pause, drain and staging
/// store discard instructions as [`copy_verified`].
pub fn copy_verified_with_limit(
    src: &mut dyn LearningStore,
    empty: &mut dyn LearningStore,
    limit: usize,
) -> StoreResult<TransferReport> {
    let frozen = src.load()?;
    let source = frozen.meta();
    let fresh = *empty.load()?.meta();
    if fresh.store_id == source.store_id {
        return Err(StoreError::WrongStore);
    }
    if fresh.seq != 0 {
        return Err(StoreError::InvalidStorage);
    }

    let mut cursor = Cursor::Start;
    let mut rows = Vec::new();
    let pages = loop {
        let expected = frozen.export(&cursor, limit)?;
        let page = src.export(&cursor, limit)?;
        if (page.major, page.minor) != (PAGE_MAJOR, PAGE_MINOR) {
            return Err(StoreError::UnsupportedFormat);
        }
        // Includes source metadata, ordinal, ordered data, cursor and end flag.
        if page != expected {
            return Err(StoreError::InvalidCursor);
        }
        rows.extend(page.rows);
        let Some(next) = page.next else {
            break page
                .ordinal
                .checked_add(1)
                .ok_or(StoreError::InvalidCursor)?;
        };
        cursor = next;
    };
    // A write during the final page has no following cursor to invalidate.
    if src.load()?.meta() != source {
        return Err(StoreError::InvalidCursor);
    }

    let count = rows.len();
    let batch = fresh.batch(vec![Mutation::Restore {
        generation: source.generation,
        legacy_imported: source.legacy_imported,
        rows,
    }])?;
    let destination = Receipt {
        store_id: fresh.store_id,
        generation: source.generation,
        seq: batch.seq,
    };
    if empty.apply(&batch)? != destination {
        return Err(StoreError::InvalidStorage);
    }
    empty.flush()?;
    let installed = empty.load()?;
    if installed.meta().receipt() != destination
        || installed.meta().legacy_imported != source.legacy_imported
        || installed.last_digest() != Some(batch.digest())
    {
        return Err(StoreError::InvalidStorage);
    }
    // Independently check the complete image, including rows an incorrect
    // pagination implementation could have skipped on both sides.
    drop(batch);
    if installed.semantic_rows() != frozen.semantic_rows() {
        return Err(StoreError::InvalidStorage);
    }
    Ok(TransferReport {
        source: source.receipt(),
        destination,
        pages,
        rows: count,
    })
}
