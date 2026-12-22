#[cfg(target_os = "linux")]
mod pipewire;

use std::process::Stdio;
use tokio::{
    io::AsyncReadExt,
    process::{Child, ChildStdout, Command},
    time::{Duration, timeout},
};
use zeta_core::voice::{InputDevice, InputDevices};

pub async fn input_devices() -> Result<InputDevices, &'static str> {
    #[cfg(target_os = "linux")]
    return Ok(pipewire::snapshot().await?.into_devices());
    #[cfg(not(target_os = "linux"))]
    Err("当前平台不支持选择输入设备")
}

const RATE: u32 = 16_000;
const BYTES_PER_SECOND: usize = RATE as usize * 2;
const FRAME: usize = BYTES_PER_SECOND / 50;
const DEVICE_ERROR: &str = "麦克风无响应，请检查输入设备和 PipeWire";
const DISCONNECTED: &str = "麦克风已断开，录音已取消";

pub struct Recorder {
    child: Child,
    stream: ChildStdout,
    pcm: Vec<u8>,
    target: Option<u64>,
}

impl Recorder {
    pub async fn start(device: Option<&InputDevice>) -> Result<Self, &'static str> {
        let target: Option<u64> = match device {
            #[cfg(target_os = "linux")]
            Some(device) => Some(pipewire::snapshot().await?.target(&device.id)?),
            #[cfg(not(target_os = "linux"))]
            Some(_) => return Err("当前平台不支持选择输入设备"),
            None => None,
        };
        let spawn = |command: &mut Command| {
            // Do not let the session manager move an active recording to another mic.
            if let Some(serial) = target {
                command.arg("--target").arg(serial.to_string()).args([
                    "--properties",
                    "{ node.dont-fallback = true node.dont-reconnect = true node.dont-move = true node.follow-default-target = false }",
                ]);
            } else {
                // Follow the current default at each start, never a saved pw-record
                // route. Losing the source mid-utterance must still cancel capture.
                command.args([
                    "--properties",
                    "{ state.restore-target = false node.dont-reconnect = true }",
                ]);
            }
            command
                .args([
                    "--raw",
                    "--format=s16",
                    "--rate=16000",
                    "--channels=1",
                    "--latency=20ms",
                    "-",
                ])
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
        };
        // A stdio block on pw-record's stdout can hold 128 ms of 16 kHz PCM.
        // Don't depend on coreutils being installed (e.g. minimal desktops).
        #[cfg(target_os = "linux")]
        let child = match spawn(Command::new("stdbuf").args(["-o0", "pw-record"])) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                spawn(&mut Command::new("pw-record"))
            }
            other => other,
        };
        #[cfg(not(target_os = "linux"))]
        let child = spawn(&mut Command::new("pw-record"));
        let mut child = child.map_err(|_| "无法启动 pw-record，请安装 PipeWire 音频工具")?;
        let stream = child.stdout.take().ok_or(DEVICE_ERROR)?;
        Ok(Self {
            child,
            stream,
            pcm: Vec::new(),
            target,
        })
    }

    async fn capture_error(&self) -> &'static str {
        if !self.pcm.is_empty() {
            return DISCONNECTED;
        }
        if self.target.is_some() {
            return "所选麦克风未连接";
        }
        if input_devices()
            .await
            .is_ok_and(|inputs| inputs.devices.is_empty())
        {
            return "未找到可用的麦克风";
        }
        DEVICE_ERROR
    }

    pub async fn next_frame(&mut self) -> Result<(u32, u8), &'static str> {
        let mut frame = [0; FRAME];
        // Stop can win the select at any await. Persist each successful read
        // immediately instead of discarding a partially filled read_exact buffer.
        let end = (self.pcm.len() / FRAME + 1) * FRAME;
        while self.pcm.len() < end {
            let needed = end - self.pcm.len();
            let n = match timeout(
                Duration::from_secs(3),
                self.stream.read(&mut frame[..needed]),
            )
            .await
            {
                Ok(Ok(n)) if n > 0 => n,
                _ => return Err(self.capture_error().await),
            };
            self.pcm.extend_from_slice(&frame[..n]);
        }
        let level = (rms(&self.pcm[end - FRAME..]).sqrt() / 8.0).min(7.0) as u8;
        Ok(((self.pcm.len() / FRAME * 20) as u32, level))
    }

    pub fn pcm(&self) -> &[u8] {
        &self.pcm
    }

    pub async fn finish_pcm(mut self, max_secs: u32) -> Result<Vec<u8>, &'static str> {
        if self.child.try_wait().map_err(|_| DEVICE_ERROR)?.is_some() {
            return Err(self.capture_error().await);
        }
        // pw-record flushes its last block on SIGTERM. Drain concurrently so a
        // full pipe cannot block shutdown. Dropping a cancelled recording still
        // uses kill_on_drop and never uploads this tail.
        #[cfg(unix)]
        if let Some(id) = self.child.id() {
            // SAFETY: this is our own unreaped child, with a positive process ID.
            unsafe { libc::kill(id as libc::pid_t, libc::SIGTERM) };
        }
        #[cfg(not(unix))]
        let _ = self.child.start_kill();
        let max = max_secs as usize * BYTES_PER_SECOND;
        let remaining = max.saturating_sub(self.pcm.len());
        let drained = timeout(
            Duration::from_millis(15),
            self.stream
                .take(remaining as u64)
                .read_to_end(&mut self.pcm),
        )
        .await;
        let _ = self.child.kill().await;
        if matches!(drained, Ok(Err(_))) {
            return Err(DEVICE_ERROR);
        }
        // Stop can beat EOF after an unplug. A new device with the same name must
        // not turn that cancelled recording into a transcription or retry.
        #[cfg(target_os = "linux")]
        if let Some(serial) = self.target
            && !pipewire::snapshot().await?.contains(serial)
        {
            return Err(DISCONNECTED);
        }
        self.pcm.truncate(self.pcm.len().min(max) & !1);
        validate(&self.pcm)?;
        Ok(self.pcm)
    }

    pub async fn finish(self) -> Result<Vec<u8>, &'static str> {
        encode(&self.finish_pcm(300).await?)
    }
}

#[cfg(unix)]
#[tokio::test]
async fn graceful_stop_keeps_the_recorders_buffered_tail() {
    let mut child = Command::new("sh")
        .args(["-c", "trap 'printf tail; exit' TERM; printf x; read wait"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stream = child.stdout.take().unwrap();
    assert_eq!(stream.read_u8().await.unwrap(), b'x');
    let recorder = Recorder {
        child,
        stream,
        pcm: vec![10; FRAME * 12],
        target: None,
    };
    let pcm = recorder.finish_pcm(1).await.unwrap();
    assert_eq!(&pcm[FRAME * 12..], b"tail");
}

fn rms(frame: &[u8]) -> f32 {
    let energy: f32 = frame
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| {
            let x = i16::from_le_bytes(*b) as f32;
            x * x
        })
        .sum();
    (energy / (FRAME / 2) as f32).sqrt()
}

fn validate(pcm: &[u8]) -> Result<(), &'static str> {
    if pcm.len() < FRAME * 12 {
        return Err("录音太短，请重新说话");
    }
    // Reject near-silence and isolated clicks, without trimming quiet syllables.
    if pcm
        .as_chunks::<FRAME>()
        .0
        .iter()
        .filter(|frame| rms(*frame) >= 100.0)
        .take(4)
        .count()
        < 4
    {
        return Err("未检测到声音，请检查麦克风");
    }
    Ok(())
}

pub fn encode(pcm: &[u8]) -> Result<Vec<u8>, &'static str> {
    validate(pcm)?;
    let len = pcm.len() as u32;
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend(b"RIFF");
    wav.extend((36 + len).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes()); // PCM
    wav.extend(1u16.to_le_bytes()); // mono
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 2).to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(len.to_le_bytes());
    wav.extend(pcm);
    Ok(wav)
}

#[test]
fn filters_clicks_and_encodes_pcm() {
    assert!(encode(&[1; FRAME]).is_err());
    let mut pcm = vec![0; FRAME * 20];
    pcm[..FRAME].fill(12);
    assert!(encode(&pcm).is_err());
    pcm[FRAME..FRAME * 5].fill(20);
    let wav = encode(&pcm).unwrap();
    assert_eq!(&wav[..4], b"RIFF");
    assert_eq!(&wav[24..28], &16000u32.to_le_bytes());
    assert_eq!(&wav[44..], pcm);
}
