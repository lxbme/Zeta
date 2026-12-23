mod pipewire;

use std::process::Stdio;
use tokio::{
    io::AsyncReadExt,
    process::{Child, ChildStdout, Command},
    time::{Duration, timeout},
};
use zeta_platform::{CaptureResult, Microphone};
use zeta_types::voice::{InputDevice, InputDevices};
const DEVICE_ERROR: &str = "麦克风无响应，请检查输入设备和 PipeWire";
const DISCONNECTED: &str = "麦克风已断开，录音已取消";

pub struct PipeWire {
    child: Child,
    stream: ChildStdout,
    target: Option<u64>,
}

impl PipeWire {
    async fn capture_error(&self, started: bool) -> &'static str {
        if started {
            return DISCONNECTED;
        }
        if self.target.is_some() {
            return "所选麦克风未连接";
        }
        if Self::input_devices()
            .await
            .is_ok_and(|inputs| inputs.devices.is_empty())
        {
            return "未找到可用的麦克风";
        }
        DEVICE_ERROR
    }
}

impl Microphone for PipeWire {
    async fn input_devices() -> CaptureResult<InputDevices> {
        Ok(pipewire::snapshot().await?.into_devices())
    }
    async fn start(device: Option<&InputDevice>) -> Result<Self, &'static str> {
        let target: Option<u64> = match device {
            Some(device) => Some(pipewire::snapshot().await?.target(&device.id)?),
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
        let child = match spawn(Command::new("stdbuf").args(["-o0", "pw-record"])) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                spawn(&mut Command::new("pw-record"))
            }
            other => other,
        };
        let mut child = child.map_err(|_| "无法启动 pw-record，请安装 PipeWire 音频工具")?;
        let stream = child.stdout.take().ok_or(DEVICE_ERROR)?;
        Ok(Self {
            child,
            stream,
            target,
        })
    }

    async fn read(&mut self, dst: &mut [u8], started: bool) -> CaptureResult<usize> {
        match timeout(Duration::from_secs(3), self.stream.read(dst)).await {
            Ok(Ok(n)) if n > 0 => Ok(n),
            _ => Err(self.capture_error(started).await),
        }
    }

    async fn finish(mut self, pcm: &mut Vec<u8>, remaining: usize) -> CaptureResult<()> {
        if self.child.try_wait().map_err(|_| DEVICE_ERROR)?.is_some() {
            return Err(self.capture_error(!pcm.is_empty()).await);
        }
        // pw-record flushes its last block on SIGTERM. Drain concurrently so a
        // full pipe cannot block shutdown. Dropping a cancelled recording still
        // uses kill_on_drop and never uploads this tail.
        if let Some(id) = self.child.id() {
            // SAFETY: this is our own unreaped child, with a positive process ID.
            unsafe { libc::kill(id as libc::pid_t, libc::SIGTERM) };
        }
        let drained = timeout(
            Duration::from_millis(15),
            self.stream.take(remaining as u64).read_to_end(pcm),
        )
        .await;
        let _ = self.child.kill().await;
        if matches!(drained, Ok(Err(_))) {
            return Err(DEVICE_ERROR);
        }
        // Stop can beat EOF after an unplug. A new device with the same name must
        // not turn that cancelled recording into a transcription or retry.
        if let Some(serial) = self.target
            && !pipewire::snapshot().await?.contains(serial)
        {
            return Err(DISCONNECTED);
        }
        Ok(())
    }
}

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
    let recorder = PipeWire {
        child,
        stream,
        target: None,
    };
    let mut pcm = vec![10; 7680];
    recorder.finish(&mut pcm, 32000 - 7680).await.unwrap();
    assert_eq!(&pcm[7680..], b"tail");
}
