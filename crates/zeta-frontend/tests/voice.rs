use std::time::{Duration, Instant};
use zeta_frontend::{
    Field,
    popup::{PopupContent, voice::VoiceCapsule},
    voice::{Action, Phase, Voice},
};
use zeta_types::{
    KeyModifiers,
    input::{Keystroke, LogicalKey, PhysicalKey, VoiceCommand, VoiceEvent},
    voice::Mode,
};

const F8: PhysicalKey = PhysicalKey::Function(8);
fn key(physical: PhysicalKey) -> Keystroke {
    Keystroke {
        physical,
        logical: LogicalKey::Unidentified,
        modifiers: KeyModifiers::none(),
    }
}
fn confirm() -> Keystroke {
    let mut stroke = key(PhysicalKey::Enter);
    stroke.modifiers.alt = true;
    stroke
}
fn editor() -> Field {
    Field {
        active: true,
        ..Default::default()
    }
}
fn voice() -> Voice {
    let mut v = Voice::default();
    v.config.enabled = true;
    v.config.hotkey = "F8".to_owned().try_into().unwrap();
    v
}
fn result(same_window: bool) -> VoiceEvent {
    VoiceEvent::Text {
        text: "语音".into(),
        same_window,
    }
}

#[test]
fn hold_and_toggle_issue_one_stop_and_accept_only_one_result() {
    let now = Instant::now();
    for mode in [Mode::Hold, Mode::Toggle] {
        let mut v = voice();
        v.config.mode = mode;
        assert_eq!(v.press(key(F8), editor(), now).action, Action::Start);
        let mut stop = v.release(F8, editor());
        if mode == Mode::Toggle {
            assert_eq!(stop, Action::None);
            stop = v.press(key(F8), editor(), now).action;
        }
        assert_eq!(stop, Action::Send(VoiceCommand::Stop));
        assert_eq!(v.release(F8, editor()), Action::None);
        assert_eq!(
            v.event(result(true), editor(), now),
            Action::Insert("语音".into())
        );
        assert_eq!(v.event(result(true), editor(), now), Action::None);
        assert!(v.content(0).is_none());
    }
}

#[test]
fn retry_after_typing_or_focus_change_requires_user_confirmation() {
    let now = Instant::now();
    for lost_focus in [false, true] {
        let mut v = voice();
        v.press(key(F8), editor(), now);
        v.release(F8, editor());
        v.event(
            VoiceEvent::Preview {
                text: "草稿".into(),
            },
            editor(),
            now,
        );
        if lost_focus {
            v.context_changed(true);
        } else {
            v.press(key(PhysicalKey::Space), editor(), now);
        }
        v.event(
            VoiceEvent::Retryable {
                message: "识别失败".into(),
            },
            editor(),
            now,
        );
        assert_eq!(
            v.press(confirm(), editor(), now).action,
            Action::Send(VoiceCommand::Retry)
        );
        v.event(
            VoiceEvent::Preview {
                text: "其他".into(),
            },
            editor(),
            now,
        );
        assert!(
            matches!(v.content(2), Some(PopupContent::Voice(VoiceCapsule::Waiting{preview,frame:2,..})) if preview.is_empty())
        );
        assert_eq!(v.event(result(true), editor(), now), Action::None);
        assert!(matches!(v.phase(), Phase::Confirm(_)));
        assert!(
            !v.press(
                confirm(),
                Field {
                    is_password: true,
                    ..editor()
                },
                now
            )
            .consumed
        );
        assert_eq!(
            v.press(confirm(), editor(), now).action,
            Action::Insert("语音".into())
        );
    }
}

#[test]
fn a_changed_target_preedit_or_sensitive_field_cannot_receive_automatic_text() {
    let now = Instant::now();
    for field in [
        Field::default(),
        Field {
            is_password: true,
            ..editor()
        },
        Field {
            is_address: true,
            ..editor()
        },
        Field {
            has_preedit: true,
            ..editor()
        },
        editor(),
    ] {
        let mut v = voice();
        let same_window = !field.editable() || field.has_preedit;
        if same_window {
            assert!(!v.press(key(F8), field, now).consumed);
        }
        v.press(key(F8), editor(), now);
        assert_eq!(v.event(result(same_window), field, now), Action::None);
        assert_eq!(
            v.tick(now + Duration::from_secs(120), editor()),
            Action::Dismiss
        );
        assert!(!v.press(confirm(), editor(), now).consumed);
    }
}

#[test]
fn standalone_modifier_waits_and_yields_to_a_normal_chord() {
    let now = Instant::now();
    for recording in [false, true] {
        let mut v = voice();
        v.config.hotkey = "LeftCtrl".to_owned().try_into().unwrap();
        let hold = v.press(key(PhysicalKey::LeftCtrl), editor(), now);
        assert!(hold.consumed);
        assert_eq!(hold.action, Action::None);
        let at = v.deadline().unwrap();
        if recording {
            assert_eq!(v.tick(at, editor()), Action::Start);
        }
        let chord = v.press(key(PhysicalKey::Alphanumeric('C')), editor(), at);
        assert_eq!(chord.replay, Some(PhysicalKey::LeftCtrl));
        assert!(!chord.consumed);
        assert_eq!(
            chord.action,
            if recording {
                Action::Dismiss
            } else {
                Action::None
            }
        );
        assert_eq!(v.tick(at, editor()), Action::None);
        assert!(v.deadline().is_none());
    }
}

#[test]
fn loss_of_focus_during_recording_cancels_and_errors_expire() {
    let now = Instant::now();
    let mut v = voice();
    v.press(key(F8), editor(), now);
    assert_eq!(v.context_changed(true), Action::Dismiss);
    assert_eq!(v.event(result(true), editor(), now), Action::None);
    v.press(key(F8), editor(), now);
    v.event(
        VoiceEvent::Failed {
            message: "网络".into(),
        },
        editor(),
        now,
    );
    assert!(matches!(v.phase(), Phase::Error(_)));
    assert_eq!(
        v.tick(now + Duration::from_secs(5), editor()),
        Action::Dismiss
    );
    assert!(v.deadline().is_none());
}
