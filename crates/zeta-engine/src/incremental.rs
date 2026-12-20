//! Only completed byte columns are cached. Pending trie prefixes in retained
//! columns can start arbitrarily far before an edit, including in long words.

use crate::mixed::Literals;
use crate::{DecodeInput, PersonalView, SnapshotId};

pub(crate) struct Revision {
    input: DecodeInput,
    literals: Literals,
    version: u64,
    snapshot_id: Option<SnapshotId>,
}

impl Revision {
    pub fn new(input: &DecodeInput, literals: Literals, view: &dyn PersonalView) -> Self {
        Self {
            input: DecodeInput {
                raw: input.raw.clone(),
                fixed: input.fixed.clone(),
                literals: Vec::new(), // Only keep prepared, validated literals.
                previous: input.previous.clone(),
                ..*input
            },
            literals,
            version: view.version(),
            snapshot_id: view.snapshot_id(),
        }
    }

    pub fn reusable(
        &self,
        input: &DecodeInput,
        literals: &Literals,
        view: &dyn PersonalView,
    ) -> usize {
        let old = &self.input;
        if self.version != view.version()
            || self.snapshot_id.is_none()
            || self.snapshot_id != view.snapshot_id()
            || old.previous != input.previous
            || old.language != input.language
            || old.limit != input.limit
        {
            return 0;
        }
        let mut end = old
            .raw
            .bytes()
            .zip(input.raw.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        while !input.raw.is_char_boundary(end) {
            end -= 1;
        }
        // Once a protected range or incoming edge changes, roll back to its
        // start, even when the raw input itself hasn't changed.
        end.min(changed(&old.fixed, &input.fixed, |s| s.keys.start))
            .min(changed(&self.literals.arcs, &literals.arcs, |s| {
                s.keys.start
            }))
    }
}

fn changed<T: PartialEq>(a: &[T], b: &[T], start: impl Fn(&T) -> usize) -> usize {
    let common = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    a[common..]
        .iter()
        .chain(&b[common..])
        .map(start)
        .min()
        .unwrap_or(usize::MAX)
}
