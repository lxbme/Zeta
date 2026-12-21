//! A proposal for a caller that can verify delivery of each editor operation.
//! Nothing here assumes that returning a Commit means it reached the editor.
use super::ZetaEngine;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualWord {
    pub text: String,
    pub syllables: Vec<&'static str>,
}

/// One edit to a manually assembled word. IDs are scoped to an engine lifetime.
/// A replacement can both withdraw a prior word and propose a different one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualEdit {
    pub id: u64,
    pub replaces: Option<u64>,
    /// Exact editor suffix that this Commit intends to replace. Empty for
    /// preedit insertion. Never derive this from the displayed new candidate.
    pub expected_suffix: String,
    /// None when undo or an ordinary candidate replaced a manual selection.
    pub word: Option<ManualWord>,
}

/// Retain ownership of the original edit through repeated undo/flip actions.
/// Returning to an old candidate does not constitute a new manual selection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ManualTarget {
    #[default]
    Ordinary,
    Selected(u64),
    Withdrawn,
}

#[derive(Default)]
pub(super) struct ManualLearning {
    pub(super) enabled: bool,
    pub(super) pending: Option<ManualEdit>,
    sequence: u64,
}

impl ZetaEngine {
    /// Delegate learning from complete character-by-character picks and their
    /// replacements to a caller with editor acknowledgements. Call at startup.
    pub fn use_managed_manual_learning(&mut self) {
        self.manual.enabled = true;
    }

    /// Consume the proposal for the most recent process_key call. Only teach
    /// after the caller has confirmed delivery of the corresponding Commit.
    pub fn take_manual_edit(&mut self) -> Option<ManualEdit> {
        self.manual.pending.take()
    }

    pub(super) fn invalidate_manual_edit(&mut self) {
        self.manual.pending = None;
        if self
            .last_commit
            .as_ref()
            .is_some_and(|last| last.manual_target != ManualTarget::Ordinary)
        {
            self.last_commit = None;
            self.syllable_picker = None;
            self.stream_picker_active = false;
        }
    }

    /// Called only on a successful commit path. Returning true also suppresses
    /// legacy preference updates that would outlive a rejected editor operation.
    pub(super) fn stage_manual_edit(
        &mut self,
        word: Option<ManualWord>,
        expected_suffix: String,
    ) -> bool {
        let Some(last) = self.last_commit.as_mut() else {
            return false;
        };
        // Re-selecting exactly the text already in the editor produces no
        // observable change. Preserve the old ID so a later undo still works.
        if last.committed_text == expected_suffix
            && (word.is_some() || last.manual_target != ManualTarget::Ordinary)
        {
            return true;
        }
        let replaces = match last.manual_target {
            ManualTarget::Selected(id) => Some(id),
            ManualTarget::Ordinary if word.is_none() => return false,
            ManualTarget::Withdrawn if word.is_none() => return true,
            _ => None,
        };
        last.manual_target = ManualTarget::Withdrawn;
        let Some(id) = self.manual.sequence.checked_add(1) else {
            return true;
        };
        self.manual.sequence = id;
        if word.is_some() {
            last.manual_target = ManualTarget::Selected(id);
            // The legacy session preference also protected this token from the
            // semantic verifier. Keep that protection without learning it.
            if let Some(token) = self.semantic_window.back_mut()
                && token.raw_input == last.raw_input
            {
                token.candidates.clear();
            }
            self.pending_suggestion = None;
        }
        self.manual.pending = Some(ManualEdit {
            id,
            replaces,
            expected_suffix,
            word,
        });
        true
    }
}
