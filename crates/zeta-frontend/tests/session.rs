use zeta_frontend::{Edit, Panel, Session, popup::PopupContent};
use zeta_types::{
    Candidate, CandidateLang, CandidateSource, EngineAction, KeyModifiers, TabPickerLayout,
    input::{KeyInput, KeyReply, Keystroke, LogicalKey, PhysicalKey, Update},
};

fn active() -> Session {
    let mut session = Session::default();
    session.field.active = true;
    session.context.observe(Some("林".into()), true);
    session
}

fn key(logical: LogicalKey) -> Keystroke {
    Keystroke {
        logical,
        physical: PhysicalKey::Unknown,
        modifiers: KeyModifiers::none(),
    }
}

fn answer(action: EngineAction) -> Option<KeyReply> {
    Some(KeyReply {
        picker_layout: None,
        action,
        learning_token: Some("t".into()),
        collection: None,
        virtual_backspace: false,
    })
}
fn commit() -> EngineAction {
    EngineAction::Commit {
        text: "林钰墨".into(),
        delete_before_chars: 1,
        mode_badge: String::new(),
        is_undo_flip: false,
        hint: None,
        candidates: vec![],
        selected_index: 0,
        semantic_trigger: None,
    }
}
fn correction(revision: u64) -> Update {
    Update::Commit {
        revision,
        text: "琳".into(),
        delete_before_chars: 1,
        expected_suffix: "林".into(),
        hint: None,
    }
}

#[test]
fn sensitive_bypass_cannot_leak_text_or_apply_a_reply() {
    let mut session = active();
    session.set_revision(4);
    session.field.is_password = true;
    let effect = session.key(
        key(LogicalKey::Character('x')),
        TabPickerLayout::Bar,
        |input| {
            assert!(matches!(input, KeyInput::Password));
            answer(commit())
        },
    );
    assert!(matches!(effect.edit, Edit::Forward));
    assert!(session.context.before.is_none());
    assert!(session.update(correction(4)).is_none());
    session.field.is_password = false;
    session.field.is_address = true;
    assert!(matches!(
        session
            .key(key(LogicalKey::Tab), TabPickerLayout::Bar, |_| panic!())
            .edit,
        Edit::Forward
    ));
}

#[test]
fn a_missing_reply_passes_the_key_through_and_retires_the_pending_edit() {
    let mut session = active();
    session.set_revision(42);
    let effect = session.key(key(LogicalKey::Tab), TabPickerLayout::Bar, |input| {
        assert!(matches!(
            input,
            KeyInput::Key {
                logical: LogicalKey::Tab,
                before: Some("林"),
                ..
            }
        ));
        None
    });
    assert!(matches!(effect.edit, Edit::Forward));
    assert!(session.update(correction(42)).is_none());
}

#[test]
fn candidate_heading_stays_out_of_the_editor_and_commit_keeps_the_receipt() {
    let mut session = active();
    let action = EngineAction::UpdatePreedit {
        revision: 9,
        preedit: String::new(),
        composition: Some("林  yu".into()),
        cursor: 0,
        candidates: vec![Candidate {
            text: "钰".into(),
            raw_input: "yu".into(),
            lang: CandidateLang::Chinese,
            score: 1.,
            source: CandidateSource::Rime,
            comment: None,
        }],
        selected_index: 0,
        mode_badge: String::new(),
        llm_trigger: None,
        hint: Some("第2/3页".into()),
    };
    let fallback = session.key(key(LogicalKey::Tab), TabPickerLayout::Grid, |_| {
        answer(action.clone())
    });
    assert!(matches!(
        fallback.panel,
        Panel::Show(PopupContent::Candidates { grid: true, .. }, _)
    ));
    let effect = session.key(key(LogicalKey::Tab), TabPickerLayout::Bar, |_| {
        let mut reply = answer(action)?;
        reply.picker_layout = Some(TabPickerLayout::Grid);
        Some(reply)
    });
    assert!(matches!(effect.edit, Edit::None));
    assert!(
        matches!(effect.panel,Panel::Show(PopupContent::Candidates{grid:true,composition:Some(c),page_label:Some(p),..},_) if c=="林  yu" && p=="2/3")
    );
    assert!(session.accepts(9));
    let effect = session.key(key(LogicalKey::Enter), TabPickerLayout::Bar, |_| {
        answer(commit())
    });
    assert!(
        matches!(effect.edit,Edit::Replace {delete_before_chars:1,text,learning_token:Some(t)} if text=="林钰墨" && t=="t")
    );
    assert!(!session.accepts(9));
}

#[test]
fn asynchronous_edits_require_the_current_focus_revision_and_suffix() {
    let mut session = active();
    session.set_revision(8);
    assert!(session.update(correction(7)).is_none());
    session.context.observe(None, true);
    assert!(session.update(correction(8)).is_none());
    session.context.observe(Some("林".into()), true);
    assert!(matches!(
        session.update(correction(8)).unwrap().edit,
        Edit::Replace {
            learning_token: None,
            ..
        }
    ));
    session.change_focus();
    assert!(session.update(correction(8)).is_none());
}

#[test]
fn a_completed_async_edit_consumes_its_revision_even_if_the_suffix_still_matches() {
    let mut session = active();
    session.set_revision(18);
    assert!(session.update(correction(18)).is_some());
    assert!(session.update(correction(18)).is_none());
}

#[test]
fn snapshots_clear_composition_and_context_when_editor_privacy_changes() {
    use zeta_frontend::{EditorState, FieldChange};
    let mut session = Session::default();
    let mut editor = EditorState {
        active: true,
        has_surrounding: true,
        surrounding_text: "林".into(),
        surrounding_cursor: 3,
        surrounding_anchor: 3,
        ..Default::default()
    };
    assert_eq!(session.observe(&editor), FieldChange::Activated);
    assert_eq!(session.context.before.as_deref(), Some("林"));
    session.field.has_preedit = true;
    session.set_revision(12);
    assert_eq!(session.observe(&editor), FieldChange::Unchanged);
    assert!(session.field.has_preedit && session.accepts(12));
    editor.is_password = true;
    assert_eq!(session.observe(&editor), FieldChange::PrivacyChanged);
    assert!(!session.field.has_preedit && !session.accepts(12));
    assert!(session.context.before.is_none());
    editor.is_password = false;
    editor.is_address = true;
    assert_eq!(session.observe(&editor), FieldChange::PrivacyChanged);
    assert!(session.context.before.is_none());
    editor.is_address = false;
    editor.active = false;
    assert_eq!(session.observe(&editor), FieldChange::Deactivated);
    assert!(session.context.before.is_none());
}
