//! Keep notifications on the TSF apartment. No thread can outlive the DLL.
//! There is one message-only window per activation. During idle periods we
//! only check for queued bytes; no RPC or document access is performed.
use crate::{service::Host, text::Decision};
use std::{
    rc::{Rc, Weak},
    time::Instant,
};
use windows::{
    Win32::{
        Foundation::*,
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::*,
};
use zeta_client::input::{Events, InputClient, Push, WindowsVoice};
use zeta_frontend::{
    Edit, Effect, Panel, Session,
    voice::{Action, Voice},
};
use zeta_types::input::{Keystroke, PhysicalKey};

pub struct Wakeup {
    hwnd: HWND,
    _host: Box<Weak<Host>>,
}

impl Wakeup {
    pub fn new(host: &Rc<Host>) -> Result<Self> {
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )?;
            let wakeup = Self {
                hwnd,
                _host: Box::new(Rc::downgrade(host)),
            };
            SetWindowSubclass(
                hwnd,
                Some(tick),
                1,
                (&*wakeup._host as *const Weak<Host>) as usize,
            )
            .ok()?;
            if SetTimer(Some(hwnd), 1, 32, None) == 0 {
                return Err(E_FAIL.into());
            }
            Ok(wakeup)
        }
    }
}

impl Drop for Wakeup {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), 1);
            let _ = RemoveWindowSubclass(self.hwnd, Some(tick), 1);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn tick(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        if msg == WM_TIMER {
            // The subclass is removed before the boxed weak reference is freed.
            if let Some(host) = (*(data as *const Weak<Host>)).upgrade() {
                host.tick();
            }
            return LRESULT(0);
        }
        DefSubclassProc(hwnd, msg, w, l)
    }
}

#[derive(Default)]
pub struct Feed {
    updates: Option<Events>,
    voice: Voice,
    stream: Option<WindowsVoice>,
    frame: u8,
    animate_at: Option<Instant>,
    pub expires: Option<Instant>,
}

impl Feed {
    pub fn new(client: &mut InputClient) -> Self {
        let mut feed = Self::default();
        if let Ok((events, options)) = client.events() {
            feed.updates = Some(events);
            feed.voice.config = options;
        }
        feed
    }

    pub fn action(&mut self, action: Action, client: &mut InputClient) -> Effect {
        let mut edit = Edit::None;
        let sent = match action {
            Action::Start => client
                .start_voice()
                .map(|stream| self.stream = Some(stream)),
            Action::Send(command) => self
                .stream
                .as_mut()
                .ok_or(std::io::ErrorKind::NotConnected.into())
                .and_then(|s| s.send(command)),
            Action::Insert(text) => {
                edit = Edit::Replace {
                    delete_before_chars: 0,
                    text,
                    learning_token: None,
                };
                Ok(())
            }
            _ => Ok(()),
        };
        if sent.is_err() {
            self.voice.failed("无法连接语音服务".into(), Instant::now());
        }
        if !self.voice.needs_stream() {
            self.stream = None;
        }
        let panel = self
            .voice
            .content(self.frame)
            .map_or(Panel::Hide, |v| Panel::Show(v, None));
        Effect { edit, panel }
    }

    pub fn press(&mut self, key: Keystroke, session: &Session) -> Option<Action> {
        let press = self.voice.press(key, session.field, Instant::now());
        if !self.voice.needs_stream() {
            self.stream = None;
        }
        press.consumed.then_some(press.action)
    }
    pub fn release(&mut self, key: PhysicalKey, session: &Session, client: &mut InputClient) {
        let action = self.voice.release(key, session.field);
        if action != Action::None {
            self.action(action, client);
        }
    }

    pub fn poll(
        &mut self,
        session: &mut Session,
        client: &mut InputClient,
    ) -> std::io::Result<Option<Decision>> {
        let now = Instant::now();
        if let Some(events) = self.updates.as_mut() {
            for _ in 0..8 {
                match events.try_read()? {
                    Some(Push::Input(update)) => {
                        if let Some(effect) = session.update(update) {
                            return Ok(Some(Decision::Edit(effect)));
                        }
                    }
                    Some(Push::VoiceSettings(settings)) => {
                        if let Some(options) = client.update_voice(settings) {
                            self.voice.config = options;
                            self.voice.cancel();
                            self.stream = None;
                            return Ok(Some(Decision::Edit(Effect {
                                edit: Edit::None,
                                panel: Panel::Hide,
                            })));
                        }
                    }
                    None => break,
                }
            }
        }
        let mut action = self.voice.tick(now, session.field);
        let mut redraw = action != Action::None;
        if let Some(stream) = self.stream.as_mut() {
            for _ in 0..12 {
                if !self.voice.needs_stream() {
                    break;
                }
                let Some(event) = stream.read_event()? else {
                    break;
                };
                action = self.voice.event(event, session.field, now);
                redraw = true;
                if action != Action::None {
                    break;
                }
            }
        }
        if matches!(self.voice.phase(), zeta_frontend::voice::Phase::Waiting)
            && self.animate_at.is_none_or(|at| at <= now)
        {
            self.animate_at = Some(now + std::time::Duration::from_millis(80));
            redraw = true;
        }
        if redraw {
            self.frame = self.frame.wrapping_add(1);
            return Ok(Some(Decision::Voice(action)));
        }
        if self.expires.is_some_and(|at| at <= now) {
            self.expires = None;
            return Ok(Some(Decision::Edit(Effect {
                edit: Edit::None,
                panel: Panel::Hide,
            })));
        }
        Ok(None)
    }
}
