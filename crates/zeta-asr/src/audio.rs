use std::process::Stdio;
use tokio::{
    io::AsyncReadExt,
    process::{Child, ChildStdout, Command},
    time::{Duration, timeout},
};

const RATE: u32 = 16_000;
const BYTES_PER_SECOND: usize = RATE as usize * 2;
const FRAME: usize = BYTES_PER_SECOND / 50;
const DEVICE_ERROR: &str = "麦克风无响应，请检查输入设备和 PipeWire";

pub struct Recorder {
    child: Child,
    stream: ChildStdout,
    pcm: Vec<u8>,
}

impl Recorder {
    pub fn start() -> Result<Self, &'static str> {
        let mut child = Command::new("pw-record")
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
            .map_err(|_| "无法启动 pw-record，请安装 PipeWire 音频工具")?;
        let stream = child.stdout.take().ok_or(DEVICE_ERROR)?;
        Ok(Self {
            child,
            stream,
            pcm: Vec::new(),
        })
    }

    pub async fn next_frame(&mut self) -> Result<(u32, u8), &'static str> {
        let mut frame = [0; FRAME];
        timeout(Duration::from_secs(3), self.stream.read_exact(&mut frame))
            .await
            .map_err(|_| DEVICE_ERROR)?
            .map_err(|_| DEVICE_ERROR)?;
        self.pcm.extend_from_slice(&frame);
        let level = (rms(&frame).sqrt() / 8.0).min(7.0) as u8;
        Ok(((self.pcm.len() / FRAME * 20) as u32, level))
    }

    pub async fn finish(mut self) -> Result<Vec<u8>, &'static str> {
        let _ = self.child.kill().await;
        encode(&self.pcm)
    }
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

fn encode(pcm: &[u8]) -> Result<Vec<u8>, &'static str> {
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
