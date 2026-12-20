//! The daemon, not either decoder, owns the shared personal service.
//! The same receipt handler is used for idle drains and piggybacked replies.
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use zeta_core::{ConfirmedChoice, EditId, ZetaEngine};
use zeta_engine::{EmptyView, PersonalView, SegmentSource};
use zeta_personal::{EventId, LearningEvent, LearningSpan, LearningView, PersonalService};
use zeta_protocol::{EDIT_WINDOW, EditReceipt, EditReply, VerifiedKey};

use crate::{
    SessionEntry,
    backend::{BackendDecision, Compatibility},
};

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
    root: u64,
}

// All edits correcting one decision share the originating barriers and the
// one currently published event. Receipt delivery can skip predecessors.
struct Contribution {
    view: Arc<LearningView>,
    applied_seq: Option<u64>,
    event: Option<EventId>,
}

#[derive(Default)]
pub(crate) struct SessionLearning {
    // None in ordinary sessions. Only the isolated worker narrows publication.
    pub(crate) replay: Option<zeta_protocol::replay::Policy>,
    pub(crate) view: Option<Arc<LearningView>>,
    edits: VecDeque<Edit>,
    contributions: HashMap<u64, Contribution>,
}

impl SessionLearning {
    pub(crate) fn pin(
        &mut self,
        engine: &mut ZetaEngine,
        learning: &Learning,
        decision: BackendDecision,
    ) {
        if !engine.decoder_idle() {
            return;
        }
        self.prepare(engine, learning, decision);
    }

    fn prepare(&mut self, engine: &mut ZetaEngine, learning: &Learning, decision: BackendDecision) {
        self.view = learning.service.as_ref().map(|s| s.view());
        if let Some(bundle) = decision
            .dictionary
            .as_ref()
            .filter(|_| decision.name == "native")
        {
            let view: Arc<dyn PersonalView> = match &self.view {
                Some(view) => view.clone(),
                None => Arc::new(EmptyView),
            };
            engine.set_native(bundle.clone(), view);
        } else {
            let view = self.view.as_ref().map(|view| {
                Arc::new(Compatibility {
                    dictionary: decision.dictionary,
                    view: view.clone(),
                }) as Arc<dyn zeta_core::hybrid::RimeView>
            });
            engine.set_rime_view(view, decision.name == "raw");
        }
    }

    fn bind(&mut self, engine: &mut ZetaEngine, id: &EditId) {
        engine.bind_edit(id);
        let (Some(choice), Some(view)) = (engine.edit_choice(id), self.view.as_ref()) else {
            return;
        };
        let root = if let Some(old) = &choice.replaces {
            let Some(root) = self.root(old) else { return };
            root
        } else {
            self.contributions.insert(
                id.op_seq,
                Contribution {
                    view: view.clone(),
                    applied_seq: None,
                    event: None,
                },
            );
            id.op_seq
        };
        self.edits.push_back(Edit {
            id: id.clone(),
            root,
        });
        if self.edits.len() > EDIT_WINDOW
            && let Some(expired) = self.edits.pop_front()
            && !self.edits.iter().any(|edit| edit.root == expired.root)
        {
            self.contributions.remove(&expired.root);
        }
    }

    fn root(&self, id: &EditId) -> Option<u64> {
        self.edits.iter().find(|e| &e.id == id).map(|e| e.root)
    }

    fn apply(&mut self, learning: &Learning, id: &EditId, choice: &ConfirmedChoice) {
        use zeta_protocol::replay::Policy;
        if self.replay == Some(Policy::Off) {
            return;
        }
        if !choice.restores.is_empty() {
            // A literal can reverse multiple independently converted domain
            // labels. Only this Applied permits the prior evidence to change.
            for target in &choice.restores {
                self.publish(learning, target, id.op_seq, Vec::new());
            }
        } else {
            let mut spans = learning_spans(choice);
            if self.replay == Some(Policy::Explicit) {
                for span in &mut spans {
                    if matches!(span, LearningSpan::Default(_) | LearningSpan::Predicted(_)) {
                        *span = LearningSpan::Break;
                    }
                }
            }
            self.publish(learning, id, id.op_seq, spans);
        }
    }

    fn publish(
        &mut self,
        learning: &Learning,
        target: &EditId,
        seq: u64,
        spans: Vec<LearningSpan>,
    ) {
        let Some(service) = &learning.service else {
            return;
        };
        let Some(root) = self.root(target) else {
            return;
        };
        let Some(active) = self.contributions.get_mut(&root) else {
            return;
        };
        if active.applied_seq.is_some_and(|applied| applied >= seq) {
            return;
        }
        active.applied_seq = Some(seq);
        if spans.iter().all(|s| matches!(s, LearningSpan::Break)) {
            if let Some(old) = active.event
                && service.undo(old).accepted()
            {
                active.event = None;
            }
            return;
        }
        // dispatch_request holds the session lock through submission.
        // IDs increase across all sessions, independent of client order.
        let event_id = EventId(learning.next.fetch_add(1, Ordering::Relaxed));
        let event = LearningEvent::new(event_id, active.view.clone(), spans);
        let state = if let Some(old) = active.event {
            service.replace(old, &event)
        } else {
            service.observe(&event)
        };
        if state.accepted() {
            active.event = Some(event_id);
        }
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
        decision: BackendDecision,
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
            self.learning.prepare(&mut self.engine, learning, decision);
        } else {
            self.learning.pin(&mut self.engine, learning, decision);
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
            // Independent singles spelling out the default form do not
            // establish a word. Group only a short, aligned correction or
            // a range already covered by a trusted single lexical edge.
            // A neighboring word alone cannot license an arbitrary run.
            let corrected = ((standalone && group.len() == 2) || group.len() == 3)
                && baseline.is_some_and(|base| {
                    let mut changes = 0;
                    for picked in &edges[start..i] {
                        let Some(original) = base.segments.iter().find(|s| {
                            s.keys == picked.keys && s.key.is_some() && s.correction.is_none()
                        }) else {
                            return false;
                        };
                        changes += usize::from(original.key != picked.key);
                    }
                    changes >= group.len() - 1
                });
            // A single explicit character already has its full reading,
            // including on a Rime fallback without a native dictionary.
            if aligned_word || corrected || (standalone && group.len() == 1) {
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
