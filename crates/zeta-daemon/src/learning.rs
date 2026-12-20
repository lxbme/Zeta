//! The daemon, not either decoder, owns the shared personal service.
//! The same receipt handler is used for idle drains and piggybacked replies.
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use zeta_core::{ConfirmedChoice, EditId, ZetaEngine};
use zeta_engine::{Bundle, EmptyView, PersonalView, SegmentSource};
use zeta_personal::{EventId, LearningEvent, LearningSpan, LearningView, PersonalService};
use zeta_protocol::{EDIT_WINDOW, EditReceipt, EditReply, VerifiedKey};

use crate::SessionEntry;

#[derive(Default)]
pub(crate) struct Learning {
    pub(crate) service: Option<Arc<PersonalService>>,
    next: AtomicU64,
}

impl Learning {
    pub(crate) fn new(service: PersonalService) -> Self {
        Self {
            service: Some(Arc::new(service)),
            next: AtomicU64::new(1),
        }
    }

    pub(crate) fn diagnostics(&self) -> String {
        let Some(service) = &self.service else {
            return "unavailable, changes cannot be saved".into();
        };
        let status = service.status();
        format!(
            "visible={}, saved={}, pending={}, paused={}, read_only={}, save_error={}, rejected={}, dropped={}",
            status.visible.seq,
            status.saved.seq,
            status.pending_writes,
            status.paused,
            status.read_only,
            status.save_error.is_some(),
            status.rejected_strong,
            status.dropped_weak
        )
    }
}

struct Edit {
    id: EditId,
    view: Arc<LearningView>,
    event: Option<EventId>,
    superseded: bool,
}

#[derive(Default)]
pub(crate) struct SessionLearning {
    pub(crate) view: Option<Arc<LearningView>>,
    edits: VecDeque<Edit>,
}

impl SessionLearning {
    pub(crate) fn pin(
        &mut self,
        engine: &mut ZetaEngine,
        learning: &Learning,
        bundle: Option<Arc<Bundle>>,
    ) {
        if !engine.decoder_idle() {
            return;
        }
        self.prepare(engine, learning, bundle);
    }

    fn prepare(
        &mut self,
        engine: &mut ZetaEngine,
        learning: &Learning,
        bundle: Option<Arc<Bundle>>,
    ) {
        self.view = learning.service.as_ref().map(|s| s.view());
        if let Some(bundle) = bundle {
            let view: Arc<dyn PersonalView> = match &self.view {
                Some(view) => view.clone(),
                None => Arc::new(EmptyView),
            };
            engine.set_native(bundle, view);
        } else {
            engine.set_rime();
        }
    }

    fn bind(&mut self, engine: &mut ZetaEngine, id: &EditId) {
        engine.bind_edit(id);
        let (Some(choice), Some(view)) = (engine.edit_choice(id), self.view.as_ref()) else {
            return;
        };
        // A correction carries the old view's pause, generation and deletion
        // barriers, even after a later composition has acquired a new view.
        let origin = if let Some(old) = &choice.replaces {
            let Some(edit) = self.edits.iter().find(|edit| &edit.id == old) else {
                return;
            };
            edit.view.clone()
        } else {
            view.clone()
        };
        if self.edits.len() == EDIT_WINDOW {
            self.edits.pop_front();
        }
        self.edits.push_back(Edit {
            id: id.clone(),
            view: origin,
            event: None,
            superseded: false,
        });
    }

    fn apply(&mut self, learning: &Learning, id: &EditId, choice: &ConfirmedChoice) {
        let Some(service) = &learning.service else {
            return;
        };
        let Some(index) = self
            .edits
            .iter()
            .position(|edit| edit.id == *id && !edit.superseded)
        else {
            return;
        };
        let previous = choice
            .replaces
            .as_ref()
            .and_then(|old| self.edits.iter().position(|edit| edit.id == *old));
        let old = previous.and_then(|i| self.edits[i].event);
        let spans = learning_spans(choice);
        let event = if spans.iter().all(|s| matches!(s, LearningSpan::Break)) {
            if let Some(old) = old {
                let _ = service.undo(old);
            }
            None
        } else {
            // dispatch_request holds the session map lock from this allocation
            // until submission. IDs increase across *all* sessions.
            let event_id = EventId(learning.next.fetch_add(1, Ordering::Relaxed));
            let event = LearningEvent::new(event_id, self.edits[index].view.clone(), spans);
            let state = if let Some(old) = old {
                service.replace(old, &event)
            } else {
                service.observe(&event)
            };
            state.accepted().then_some(event_id)
        };
        if let Some(i) = previous {
            self.edits[i].superseded = true;
        }
        self.edits[index].event = event;
    }
}

impl SessionEntry {
    pub(crate) fn receive_edits(&mut self, learning: &Learning, receipts: &[EditReceipt]) {
        for receipt in receipts {
            if self.edits.resolve(&receipt.id, receipt.outcome)
                && let Some(choice) = self.engine.confirm_edit(&receipt.id, receipt.outcome)
            {
                self.learning.apply(learning, &receipt.id, &choice);
            }
        }
    }

    pub(crate) fn verified(
        &mut self,
        input: &VerifiedKey,
        learning: &Learning,
        bundle: Option<Arc<Bundle>>,
    ) -> EditReply {
        if input.evidence.completed_boundary {
            self.engine.complete_external_boundary();
        }
        if self.engine.is_stream_picker_active()
            && self.engine.active_raw().is_empty()
            && input
                .key
                .as_ascii_char()
                .is_some_and(|ch| ch.is_ascii_alphabetic())
            && !input.key.modifiers.has_non_shift()
        {
            // One key can both replace the old edit and start a fresh
            // composition. Stage the next resources before that transition.
            self.learning.prepare(&mut self.engine, learning, bundle);
        } else {
            self.learning.pin(&mut self.engine, learning, bundle);
        }
        let reply = self.edits.process(&mut self.engine, input);
        self.learning.bind(&mut self.engine, &reply.id);
        reply
    }
}

/// Classify only the selected canonical edges. A sentence alternative is
/// never itself a new lexeme, and unrelated literals split adjacency.
fn learning_spans(choice: &ConfirmedChoice) -> Vec<LearningSpan> {
    let Some(path) = &choice.chosen else {
        return Vec::new();
    };
    let edges = &path.segments;
    if !choice.explicit {
        return edges
            .iter()
            .map(|s| LearningSpan::automatic(s, false))
            .collect();
    }
    let baseline = choice.paths.first();
    let mut result = Vec::new();
    let mut i = 0;
    while i < edges.len() {
        if let Some(Some(context)) = choice.neighbors.get(i) {
            result.push(LearningSpan::automatic(context, false));
            i += 1;
            while i < edges.len() && edges[i].keys.end <= context.keys.end {
                i += 1;
            }
            continue;
        }
        let edge = &edges[i];
        let Some(key) = edge.key.as_ref().filter(|_| edge.correction.is_none()) else {
            result.push(LearningSpan::Break);
            i += 1;
            continue;
        };
        if edge.source == SegmentSource::Fixed && key.reading().len() == 1 {
            let start = i;
            let mut group = Vec::new();
            while i < edges.len()
                && edges[i].source == SegmentSource::Fixed
                && !matches!(choice.neighbors.get(i), Some(Some(_)))
            {
                let Some(single) = edges[i].key.as_ref().filter(|k| k.reading().len() == 1) else {
                    break;
                };
                group.push(single.clone());
                i += 1;
            }
            // A whole spelling assembled in the picker, or a run with
            // independently selected word boundaries. A two-character tail
            // alone is insufficient evidence for a new word inside a phrase.
            let standalone = start == 0 && i == edges.len();
            let range = edges[start].keys.start..edges[i - 1].keys.end;
            let aligned_word = baseline.is_some_and(|base| {
                base.segments
                    .iter()
                    .any(|s| s.keys == range && s.key.is_some() && s.correction.is_none())
            });
            // Without a corroborating word boundary, do not turn a long
            // sequence of individual picks into a stored phrase or sentence.
            let bounded = !standalone
                && group.len() >= 3
                && baseline.is_some_and(|base| {
                    edges[start..i]
                        .iter()
                        .filter(|picked| {
                            base.segments
                                .iter()
                                .any(|s| s.keys == picked.keys && s.key == picked.key)
                        })
                        .count()
                        <= 1
                });
            if aligned_word || bounded || (standalone && group.len() <= 3) {
                result.push(LearningSpan::Selected(group));
            } else {
                result.extend(group.into_iter().map(LearningSpan::Partial));
            }
        } else {
            let unchanged = baseline.is_some_and(|base| {
                base.segments
                    .iter()
                    .any(|s| s.keys == edge.keys && s.key == edge.key)
            });
            if edges.len() == 1
                || edge.source == SegmentSource::Fixed
                || !unchanged && key.reading().len() > 1
            {
                result.push(LearningSpan::Selected(vec![key.clone()]));
            } else if unchanged {
                result.push(LearningSpan::automatic(edge, false));
            } else {
                result.push(LearningSpan::Partial(key.clone()));
            }
            i += 1;
        }
    }
    result
}
