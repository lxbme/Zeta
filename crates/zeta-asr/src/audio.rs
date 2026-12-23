use zeta_platform::Microphone;
use zeta_types::voice::InputDevice;

const RATE: u32 = 16_000;
const BYTES_PER_SECOND: usize = RATE as usize * 2;
const FRAME: usize = BYTES_PER_SECOND / 50;

pub struct Recorder<C> {
    capture: C,
    pcm: Vec<u8>,
}

impl<C: Microphone> Recorder<C> {
    pub async fn start(device: Option<&InputDevice>) -> Result<Self, &'static str> {
        Ok(Self {
            capture: C::start(device).await?,
            pcm: Vec::new(),
        })
    }
    pub async fn next_frame(&mut self) -> Result<(u32, u8), &'static str> {
        let mut frame = [0; FRAME];
        // Stop can win the select at any await. Persist each successful read
        // immediately instead of discarding a partially filled read_exact buffer.
        let end = (self.pcm.len() / FRAME + 1) * FRAME;
        while self.pcm.len() < end {
            let needed = end - self.pcm.len();
            let n = self
                .capture
                .read(&mut frame[..needed], !self.pcm.is_empty())
                .await?;
            if n == 0 || n > needed {
                return Err("麦克风数据无效");
            }
            self.pcm.extend_from_slice(&frame[..n]);
        }
        let level = (rms(&self.pcm[end - FRAME..]).sqrt() / 8.0).min(7.0) as u8;
        Ok(((self.pcm.len() / FRAME * 20) as u32, level))
    }

    pub fn pcm(&self) -> &[u8] {
        &self.pcm
    }

    pub async fn finish_pcm(mut self, max_secs: u32) -> Result<Vec<u8>, &'static str> {
        let max = max_secs as usize * BYTES_PER_SECOND;
        let remaining = max.saturating_sub(self.pcm.len());
        self.capture.finish(&mut self.pcm, remaining).await?;
        self.pcm.truncate(self.pcm.len().min(max) & !1);
        validate(&self.pcm)?;
        Ok(self.pcm)
    }

    pub async fn finish(self) -> Result<Vec<u8>, &'static str> {
        encode(&self.finish_pcm(300).await?)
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
