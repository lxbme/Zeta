//! A native frontend provides a key and an input-only round trip. It executes
//! the resulting edit before presenting the panel, checking focus again after
//! any reentrant editor operation.
use crate::{
    EditorState, Session, extract_utf8_prefix,
    popup::{PopupContent, extract_page_info},
};
use zeta_types::{
    Candidate, EngineAction, TabPickerLayout,
    input::{CollectionOffer, KeyInput, KeyReply, Keystroke, Update},
};

/// Committed field state. Native adapters may buffer a newer snapshot until
/// their platform publishes a complete edit transaction.
#[derive(Default, Debug, Clone, Copy)]
pub struct Field {
    pub active: bool,
    pub is_password: bool,
    pub is_address: bool,
    pub has_preedit: bool,
}

impl Field {
    pub fn editable(self) -> bool {
        self.active && !self.is_password && !self.is_address
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldChange {
    Activated,
    Deactivated,
    PrivacyChanged,
    Unchanged,
}

pub enum Edit {
    /// No editor call. A candidate-only change can still consume a key.
    None,
    Forward,
    Preedit {
        text: String,
        cursor: usize,
    },
    Replace {
        delete_before_chars: usize,
        text: String,
        learning_token: Option<String>,
    },
}

pub enum Panel {
    Keep,
    Hide,
    Show(PopupContent, Option<CollectionOffer>),
}

pub struct Effect {
    pub edit: Edit,
    pub panel: Panel,
}

impl Effect {
    fn forward(panel: Panel) -> Self {
        Self {
            edit: Edit::Forward,
            panel,
        }
    }
}

impl Panel {
    fn candidates(
        composition: Option<String>,
        candidates: Vec<Candidate>,
        selected_index: usize,
        hint: Option<&str>,
        grid: bool,
        offer: Option<CollectionOffer>,
    ) -> Self {
        let (page_label, show_page_keys) = extract_page_info(hint);
        Self::Show(
            PopupContent::Candidates {
                composition,
                candidates,
                selected_index,
                page_label,
                show_page_keys,
                grid,
            },
            offer,
        )
    }

    fn hint(hint: Option<&str>) -> Self {
        match hint.filter(|s| !s.is_empty()) {
            Some(hint) => Self::Show(PopupContent::from_hint(hint, false), None),
            None => Self::Hide,
        }
    }
}

impl Session {
    /// Apply a complete native transaction. Keep unacknowledged edits across
    /// ordinary echoes, but clear them on a change of target or field policy.
    pub fn observe(&mut self, editor: &EditorState) -> FieldChange {
        let change = match (self.field.active, editor.active) {
            (false, true) => FieldChange::Activated,
            (true, false) => FieldChange::Deactivated,
            (true, true)
                if self.field.is_password != editor.is_password
                    || self.field.is_address != editor.is_address =>
            {
                FieldChange::PrivacyChanged
            }
            _ => FieldChange::Unchanged,
        };
        if change != FieldChange::Unchanged {
            self.field.has_preedit = false;
            self.invalidate();
        }
        self.field.active = editor.active;
        self.field.is_password = editor.is_password;
        self.field.is_address = editor.is_address;
        let echo = (editor.has_surrounding && self.field.editable())
            .then(|| extract_utf8_prefix(&editor.surrounding_text, editor.surrounding_cursor));
        if self.virtual_backspace
            && change == FieldChange::Unchanged
            && editor.surrounding_cursor == editor.surrounding_anchor
            && echo
                .as_deref()
                .is_some_and(|s| self.context.is_replacement_echo(s))
        {
            return change;
        }
        self.context.observe(
            echo,
            change != FieldChange::Unchanged
                || !self.field.editable()
                || editor.surrounding_cursor != editor.surrounding_anchor,
        );
        change
    }

    pub fn handles(&self, key: zeta_types::input::LogicalKey) -> bool {
        self.field.active && !self.field.is_address && key.is_input()
    }

    pub fn key(
        &mut self,
        key: Keystroke,
        layout: TabPickerLayout,
        send: impl FnOnce(KeyInput<'_>) -> Option<KeyReply>,
    ) -> Effect {
        if !self.handles(key.logical) {
            return Effect::forward(Panel::Keep);
        }
        // An ordinary keystroke supersedes any queued response. A fresh
        // reply can opt back in with its own revision.
        self.invalidate();
        if self.field.is_password {
            self.context.observe(None, true);
            let _ = send(KeyInput::Password);
            return Effect::forward(Panel::Hide);
        }
        let Some(reply) = send(KeyInput::Key {
            logical: key.logical,
            modifiers: key.modifiers,
            before: self.context.before.as_deref(),
        }) else {
            self.context.observe(None, true);
            return Effect::forward(Panel::Hide);
        };
        self.virtual_backspace = reply.virtual_backspace;
        // Older daemons do not report the active picker layout.
        let grid = reply.picker_layout.unwrap_or(layout) == TabPickerLayout::Grid;
        match reply.action {
            EngineAction::PassThrough {
                llm_trigger,
                semantic_trigger,
                ..
            } => {
                self.revision = semantic_trigger
                    .map(|t| t.revision)
                    .or_else(|| llm_trigger.map(|t| t.revision));
                self.context
                    .forward(key.logical, key.modifiers, self.virtual_backspace);
                Effect::forward(Panel::Hide)
            }
            EngineAction::UpdatePreedit {
                revision,
                preedit,
                composition,
                cursor,
                candidates,
                selected_index,
                hint,
                ..
            } => {
                self.set_revision(revision);
                let panel = if preedit.is_empty() && candidates.is_empty() {
                    Panel::Hide
                } else {
                    Panel::candidates(
                        composition,
                        candidates,
                        selected_index,
                        hint.as_deref(),
                        grid && preedit.is_empty(),
                        reply.collection,
                    )
                };
                let edit = if preedit.is_empty() && !self.field.has_preedit {
                    Edit::None
                } else {
                    Edit::Preedit {
                        text: preedit,
                        cursor,
                    }
                };
                Effect { edit, panel }
            }
            EngineAction::Commit {
                text,
                delete_before_chars,
                hint,
                candidates,
                selected_index,
                semantic_trigger,
                ..
            } => {
                self.revision = semantic_trigger.map(|t| t.revision);
                let panel = if candidates.is_empty() {
                    Panel::hint(hint.as_deref())
                } else {
                    Panel::candidates(
                        None,
                        candidates,
                        selected_index,
                        hint.as_deref(),
                        grid,
                        None,
                    )
                };
                Effect {
                    edit: Edit::Replace {
                        delete_before_chars,
                        text,
                        learning_token: reply.learning_token,
                    },
                    panel,
                }
            }
        }
    }

    pub fn update(&mut self, update: Update) -> Option<Effect> {
        if !self.field.editable() {
            return None;
        }
        Some(match update {
            Update::Candidates {
                revision,
                preedit,
                candidates,
                selected_index,
            } if self.accepts(revision) => {
                let panel = if preedit.is_empty() && candidates.is_empty() {
                    Panel::Hide
                } else {
                    Panel::candidates(None, candidates, selected_index, None, false, None)
                };
                Effect {
                    edit: Edit::Preedit {
                        cursor: preedit.len(),
                        text: preedit,
                    },
                    panel,
                }
            }
            Update::Hint { revision, hint } if self.accepts(revision) && !hint.is_empty() => {
                Effect {
                    edit: Edit::None,
                    panel: Panel::Show(PopupContent::from_hint(&hint, true), None),
                }
            }
            Update::Commit {
                revision,
                text,
                delete_before_chars,
                expected_suffix,
                hint,
            } if self.allows_edit(revision, self.context.before.as_deref(), &expected_suffix) => {
                // Claim the revision before native editing can re-enter the event loop.
                self.invalidate();
                Effect {
                    edit: Edit::Replace {
                        delete_before_chars,
                        text,
                        learning_token: None,
                    },
                    panel: Panel::hint(hint.as_deref()),
                }
            }
            _ => return None,
        })
    }
}
