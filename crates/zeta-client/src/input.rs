//! Session-scoped input IPC. Only this adapter maps input data to v1 envelopes.
use crate::channel::Channel;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use zeta_protocol::ipc::SyncIpcStream;
use zeta_protocol::{DaemonRequest, DaemonResponse, VoiceCommand, VoiceEvent};
use zeta_types::{
    KeyModifiers,
    input::{KeyInput, KeyReply, PersonalKey, PersonalResult, Update, VoiceOptions},
    voice::VoiceConfig,
};

pub struct InputClient {
    channel: Channel,
    session_id: String,
    app_class: Option<String>,
    voice: VoiceConfig,
}

impl InputClient {
    pub fn new(endpoint: PathBuf, session_id: String) -> Self {
        Self {
            channel: Channel::input(endpoint),
            session_id,
            app_class: None,
            voice: VoiceConfig::default(),
        }
    }

    /// In-process IMEs can identify the editor without waiting for a
    /// foreground-window notification. Other clients use the daemon tracker.
    pub fn set_app_class(&mut self, class: String) {
        self.app_class = Some(class);
    }

    /// Returns true when the host needs virtual backspaces instead of atomic deletion.
    pub fn focus(&mut self, is_password: bool) -> bool {
        self.try_focus(is_password).unwrap_or(false)
    }

    /// A disconnected input method must leave the original key with the host.
    pub fn try_focus(&mut self, is_password: bool) -> Option<bool> {
        match self.channel.request(&DaemonRequest::FocusIn {
            session_id: self.session_id.clone(),
            app_class: if is_password {
                String::new()
            } else {
                self.app_class.clone().unwrap_or_default()
            },
            app_title: String::new(),
            is_password,
        })? {
            DaemonResponse::Ok { chromium_client } => Some(chromium_client),
            _ => None,
        }
    }

    pub fn key(&mut self, key: KeyInput<'_>) -> Option<KeyReply> {
        let (keyval, modifiers, surrounding_before, is_password) = match key {
            KeyInput::Password => (0, KeyModifiers::none(), None, true),
            KeyInput::Key {
                logical,
                modifiers,
                before,
            } => (logical.v1(), modifiers, before.map(str::to_owned), false),
        };
        let DaemonResponse::Action {
            action,
            picker_layout,
            learning_token,
            collection,
            chromium_client,
        } = self.channel.request(&DaemonRequest::KeyEvent {
            session_id: self.session_id.clone(),
            keyval,
            modifiers,
            surrounding_before,
            app_class: if is_password {
                None
            } else {
                self.app_class.clone()
            },
            app_title: None,
            is_password,
            learning_receipts: !is_password,
        })?
        else {
            return None;
        };
        Some(KeyReply {
            action,
            picker_layout,
            learning_token,
            collection,
            virtual_backspace: chromium_client,
        })
    }

    pub fn collect(&mut self, token: String, key: PersonalKey) -> Option<PersonalResult> {
        match self.channel.request(&DaemonRequest::CollectCandidate {
            session_id: self.session_id.clone(),
            token,
            key,
        })? {
            DaemonResponse::Personal(reply) => Some(reply.result),
            _ => None,
        }
    }

    pub fn confirm(&mut self, token: String) {
        self.channel.request(&DaemonRequest::ConfirmLearning {
            session_id: self.session_id.clone(),
            token,
        });
    }

    pub fn reset(&mut self) -> bool {
        matches!(
            self.channel.request(&DaemonRequest::Reset {
                session_id: self.session_id.clone()
            }),
            Some(DaemonResponse::Ok { .. })
        )
    }

    /// Compare all provider settings, even when the visible controls are unchanged.
    pub fn update_voice(&mut self, settings: VoiceSettings) -> Option<VoiceOptions> {
        if self.voice == settings.0 {
            return None;
        }
        self.voice = settings.0;
        Some(VoiceOptions::from(&self.voice))
    }

    pub fn voice<S: Read + Write>(&self, stream: S) -> io::Result<VoiceStream<S>> {
        VoiceStream::start(stream, &self.voice)
    }

    pub fn voice_committed(&mut self) {
        self.channel.request(&DaemonRequest::VoiceCommitted {
            session_id: self.session_id.clone(),
        });
    }

    pub fn close(&mut self) {
        self.channel.request(&DaemonRequest::CloseSession {
            session_id: self.session_id.clone(),
        });
    }
}

/// The adapter keeps the complete provider snapshot for the v1 handshake.
/// Editors receive only VoiceOptions through InputClient::update_voice.
pub struct VoiceSettings(VoiceConfig);

pub enum Push {
    Input(Update),
    VoiceSettings(VoiceSettings),
}

impl TryFrom<DaemonResponse> for Push {
    type Error = ();
    fn try_from(response: DaemonResponse) -> Result<Self, ()> {
        Ok(Self::Input(match response {
            DaemonResponse::AsyncUpdate {
                revision,
                preedit,
                candidates,
                selected_index,
                ..
            } => Update::Candidates {
                revision,
                preedit,
                candidates,
                selected_index,
            },
            DaemonResponse::SemanticHint { revision, hint, .. } => Update::Hint { revision, hint },
            DaemonResponse::AsyncCommit {
                revision,
                text,
                delete_before_chars,
                expected_suffix,
                hint,
                ..
            } => Update::Commit {
                revision,
                text,
                delete_before_chars,
                expected_suffix,
                hint,
            },
            DaemonResponse::VoiceSettings { config } => {
                return Ok(Self::VoiceSettings(VoiceSettings(config)));
            }
            _ => return Err(()),
        }))
    }
}

#[cfg(windows)]
pub struct Events {
    stream: BufReader<SyncIpcStream>,
    partial: Vec<u8>,
}

#[cfg(windows)]
impl InputClient {
    fn open_stream(&self) -> io::Result<SyncIpcStream> {
        use std::time::{Duration, Instant};
        let mut stream = SyncIpcStream::try_connect(&self.channel.socket_path)?;
        stream.set_deadline(Instant::now() + Duration::from_millis(80));
        stream.set_write_timeout(Some(Duration::from_millis(80)))?;
        Ok(stream)
    }

    pub fn events(&mut self) -> io::Result<(Events, VoiceOptions)> {
        let mut stream = self.open_stream()?;
        write_message(
            &mut stream,
            &DaemonRequest::Subscribe {
                session_id: self.session_id.clone(),
            },
        )?;
        let mut sub = Subscription(BufReader::new(stream));
        if !matches!(sub.response()?, DaemonResponse::Ok { .. }) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Subscribe always queues settings first. Include them in the bounded
        // handshake so a dictation shortcut can be the first key after focus.
        let DaemonResponse::VoiceSettings { config } = sub.response()? else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        self.voice = config;
        sub.0.get_mut().poll_reads();
        Ok((
            Events {
                stream: sub.0,
                partial: Vec::new(),
            },
            VoiceOptions::from(&self.voice),
        ))
    }

    pub fn start_voice(&self) -> io::Result<WindowsVoice> {
        let mut stream = self.open_stream()?;
        stream.poll_reads();
        self.voice(stream)
    }
}

#[cfg(windows)]
pub type WindowsVoice = VoiceStream<SyncIpcStream>;

#[cfg(windows)]
impl Events {
    pub fn try_read(&mut self) -> io::Result<Option<Push>> {
        use std::io::ErrorKind;
        const LIMIT: usize = 1024 * 1024;
        let result = (&mut self.stream)
            .take((LIMIT - self.partial.len()) as u64)
            .read_until(b'\n', &mut self.partial);
        match result {
            Ok(0) => Err(ErrorKind::UnexpectedEof.into()),
            Ok(_) if self.partial.last() != Some(&b'\n') => Err(ErrorKind::InvalidData.into()),
            Ok(_) => {
                let response: DaemonResponse = serde_json::from_slice(&self.partial)?;
                self.partial.clear();
                Ok(response.try_into().ok())
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }
}

pub struct Subscription(BufReader<SyncIpcStream>);

impl Subscription {
    pub fn open(endpoint: &Path, session_id: &str) -> io::Result<Self> {
        let mut stream = SyncIpcStream::connect(endpoint)?;
        write_message(
            &mut stream,
            &DaemonRequest::Subscribe {
                session_id: session_id.to_owned(),
            },
        )?;
        let mut this = Self(BufReader::new(stream));
        if !matches!(this.response()?, DaemonResponse::Ok { .. }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "subscription refused",
            ));
        }
        Ok(this)
    }

    fn response(&mut self) -> io::Result<DaemonResponse> {
        let mut line = String::new();
        if self.0.read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(serde_json::from_str(&line)?)
    }

    pub fn read(&mut self) -> io::Result<Push> {
        loop {
            if let Ok(push) = self.response()?.try_into() {
                return Ok(push);
            }
        }
    }
}

fn write_message(writer: &mut impl Write, value: &impl serde::Serialize) -> io::Result<()> {
    let mut encoded = serde_json::to_vec(value)?;
    encoded.push(b'\n');
    writer.write_all(&encoded)?;
    writer.flush()
}

/// NDJSON framing only. Each native adapter owns the transport and wakeups.
pub struct VoiceStream<S> {
    stream: S,
    buffer: Vec<u8>,
}

impl<S: Read + Write> VoiceStream<S> {
    fn start(mut stream: S, config: &VoiceConfig) -> io::Result<Self> {
        write_message(
            &mut stream,
            &DaemonRequest::VoiceStart {
                config: config.clone(),
            },
        )?;
        Ok(Self {
            stream,
            buffer: Vec::new(),
        })
    }

    pub fn transport(&self) -> &S {
        &self.stream
    }

    pub fn send(&mut self, command: VoiceCommand) -> io::Result<()> {
        write_message(&mut self.stream, &command)
    }

    pub fn read_event(&mut self) -> io::Result<Option<VoiceEvent>> {
        loop {
            if let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
                let event = serde_json::from_slice(&self.buffer[..end])?;
                self.buffer.drain(..=end);
                return Ok(Some(event));
            }
            let mut chunk = [0; 4096];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.buffer.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    #[test]
    fn fragmented_result_and_cancellation() {
        let (a, mut b) = UnixStream::pair().unwrap();
        a.set_nonblocking(true).unwrap();
        let mut voice = VoiceStream {
            stream: a,
            buffer: Vec::new(),
        };
        let mut data = serde_json::to_vec(&VoiceEvent::Text {
            text: "语音".into(),
            same_window: true,
        })
        .unwrap();
        data.push(b'\n');
        let mid = data.iter().position(|b| !b.is_ascii()).unwrap() + 1;
        b.write_all(&data[..mid]).unwrap();
        assert!(voice.read_event().unwrap().is_none());
        b.write_all(&data[mid..]).unwrap();
        assert!(
            matches!(voice.read_event().unwrap(),Some(VoiceEvent::Text{text,..}) if text=="语音")
        );
        drop(voice);
        assert_eq!(b.read(&mut [0]).unwrap(), 0);
    }
}
