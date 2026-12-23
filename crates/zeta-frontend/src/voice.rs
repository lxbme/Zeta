//! Dictation lifecycle. The adapter owns the stream, editor and redraw clock.
use crate::{
    Field,
    popup::{
        PopupContent,
        voice::{BARS, VoiceCapsule},
    },
};
use std::time::{Duration, Instant};
use zeta_types::{
    input::{Keystroke, PhysicalKey, VoiceCommand, VoiceEvent, VoiceOptions},
    voice::Mode,
};

pub const MODIFIER_HOLD: Duration = Duration::from_millis(220);

#[derive(Default, Debug)]
pub enum Phase {
    #[default]
    Idle,
    Recording,
    Waiting,
    Retry(String),
    Confirm(String),
    Error(String),
}

/// An insert or dismissal also closes the current stream. A terminal event
/// must never be followed by another read from that stream.
#[derive(Default, Debug, PartialEq, Eq)]
pub enum Action {
    #[default]
    None,
    Start,
    Send(VoiceCommand),
    Insert(String),
    Dismiss,
}

#[derive(Default)]
pub struct Press {
    pub consumed: bool,
    /// A previously intercepted modifier became part of an ordinary chord.
    pub replay: Option<PhysicalKey>,
    pub action: Action,
}

#[derive(Default)]
pub struct Voice {
    pub config: VoiceOptions,
    phase: Phase,
    moved: bool,
    levels: [u8; BARS],
    preview: String,
    millis: u32,
    expires: Option<Instant>,
    modifier: Option<PhysicalKey>,
    start_at: Option<Instant>,
}

impl Voice {
    pub fn phase(&self) -> &Phase {
        &self.phase
    }
    pub fn modifier(&self) -> Option<PhysicalKey> {
        self.modifier
    }
    pub fn moved(&self) -> bool {
        self.moved
    }
    pub fn preview(&self) -> &str {
        &self.preview
    }
    pub fn needs_stream(&self) -> bool {
        matches!(
            self.phase,
            Phase::Recording | Phase::Waiting | Phase::Retry(_)
        )
    }

    fn reset(&mut self, phase: Phase, expires: Option<Instant>) {
        self.phase = phase;
        self.expires = expires;
        self.moved = false;
        self.levels = [0; BARS];
        self.preview.clear();
        self.millis = 0;
    }

    fn disarm(&mut self) {
        self.modifier = None;
        self.start_at = None;
    }

    pub fn cancel(&mut self) -> Action {
        self.disarm();
        if matches!(self.phase, Phase::Idle) {
            return Action::None;
        }
        self.reset(Phase::Idle, None);
        Action::Dismiss
    }

    pub fn context_changed(&mut self, lost_focus: bool) -> Action {
        self.moved = true;
        self.preview.clear();
        if lost_focus {
            self.disarm();
            if matches!(self.phase, Phase::Recording) {
                return self.cancel();
            }
        }
        Action::None
    }

    pub fn failed(&mut self, message: String, now: Instant) {
        self.reset(Phase::Error(message), Some(now + Duration::from_secs(5)));
    }

    fn send(&mut self, command: VoiceCommand) -> Action {
        self.phase = Phase::Waiting;
        Action::Send(command)
    }

    fn trigger(&mut self, field: Field) -> Action {
        match self.phase {
            Phase::Recording if self.config.mode == Mode::Toggle => self.send(VoiceCommand::Stop),
            Phase::Idle | Phase::Error(_)
                if self.config.enabled && field.editable() && !field.has_preedit =>
            {
                self.reset(Phase::Recording, None);
                Action::Start
            }
            _ => Action::None,
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.start_at.into_iter().chain(self.expires).min()
    }

    pub fn tick(&mut self, now: Instant, field: Field) -> Action {
        if self.start_at.is_some_and(|at| now >= at) {
            self.start_at = None;
            let action = self.trigger(field);
            if action != Action::None {
                return action;
            }
        }
        if self.expires.is_some_and(|at| now >= at) {
            return self.cancel();
        }
        Action::None
    }

    pub fn press(&mut self, key: Keystroke, field: Field, now: Instant) -> Press {
        let mut result = Press::default();
        if !self.config.enabled || !field.editable() {
            return result;
        }
        if key.physical == PhysicalKey::Escape && !matches!(self.phase, Phase::Idle) {
            result.consumed = true;
            result.action = self.cancel();
            return result;
        }
        if self.modifier.is_some() {
            result.replay = self.modifier;
            self.disarm();
            if self.config.mode == Mode::Hold && matches!(self.phase, Phase::Recording) {
                result.action = self.cancel();
            }
        }
        if key.physical == PhysicalKey::Enter && key.modifiers.alt && !field.has_preedit {
            result.action = match &self.phase {
                Phase::Retry(_) => {
                    self.preview.clear();
                    self.send(VoiceCommand::Retry)
                }
                Phase::Confirm(text) => {
                    let insert = Action::Insert(text.clone());
                    self.cancel();
                    insert
                }
                _ => {
                    self.moved = true;
                    return result;
                }
            };
            result.consumed = true;
        } else if self.config.hotkey.matches(key.physical, key.modifiers)
            && (!field.has_preedit || matches!(self.phase, Phase::Recording))
            && matches!(self.phase, Phase::Idle | Phase::Error(_) | Phase::Recording)
        {
            if key.physical.is_modifier() {
                self.modifier = Some(key.physical);
                if self.config.mode == Mode::Hold {
                    self.start_at = Some(now + MODIFIER_HOLD);
                }
            } else {
                result.action = self.trigger(field);
            }
            result.consumed = true;
        } else if !self.config.hotkey.requires_modifier(key.physical) {
            // Pressing the modifiers of a toggle shortcut again is not editing.
            self.moved = true;
        }
        result
    }

    pub fn release(&mut self, key: PhysicalKey, field: Field) -> Action {
        if self.modifier == Some(key) {
            self.disarm();
            if self.config.mode == Mode::Toggle {
                return self.trigger(field);
            }
        } else if key != self.config.hotkey.key() && !self.config.hotkey.requires_modifier(key) {
            return Action::None;
        }
        if self.config.mode == Mode::Hold && matches!(self.phase, Phase::Recording) {
            return self.send(VoiceCommand::Stop);
        }
        Action::None
    }

    pub fn event(&mut self, event: VoiceEvent, field: Field, now: Instant) -> Action {
        if !self.needs_stream() {
            return Action::None;
        }
        match event {
            VoiceEvent::Level { millis, level } => {
                self.millis = millis;
                self.levels.rotate_left(1);
                self.levels[BARS - 1] = level;
            }
            VoiceEvent::Preview { text } => {
                if !self.moved && matches!(self.phase, Phase::Recording | Phase::Waiting) {
                    self.preview = text;
                }
            }
            VoiceEvent::Transcribing => self.phase = Phase::Waiting,
            VoiceEvent::Retryable { message } => self.phase = Phase::Retry(message),
            VoiceEvent::Failed { message } => self.failed(message, now),
            VoiceEvent::Text { text, same_window } => {
                if self.config.auto_commit
                    && !self.moved
                    && same_window
                    && field.editable()
                    && !field.has_preedit
                {
                    self.cancel();
                    return Action::Insert(text);
                }
                self.reset(Phase::Confirm(text), Some(now + Duration::from_secs(120)));
            }
        }
        Action::None
    }

    pub fn content(&self, frame: u8) -> Option<PopupContent> {
        let local = self.config.local;
        Some(PopupContent::Voice(match &self.phase {
            Phase::Idle => return None,
            Phase::Recording => VoiceCapsule::Recording {
                levels: self.levels,
                preview: self.preview.clone(),
                seconds: self.millis / 1000,
                remaining: self
                    .config
                    .max_duration_secs
                    .saturating_sub(self.millis / 1000),
                local,
            },
            Phase::Waiting => VoiceCapsule::Waiting {
                frame,
                preview: self.preview.clone(),
                local,
            },
            Phase::Retry(message) => VoiceCapsule::Retry(message.clone()),
            Phase::Confirm(_) => VoiceCapsule::Confirm,
            Phase::Error(message) => VoiceCapsule::Error(message.clone()),
        }))
    }
}
