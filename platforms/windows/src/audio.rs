//! WASAPI and its COM objects live on one worker. The async consumer only
//! owns PCM and channels. Closing the receiver cancels without a final upload.
use std::{collections::VecDeque, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Media::Audio::*,
        System::Com::{StructuredStorage::PropVariantToStringAlloc, *},
    },
    core::*,
};
use zeta_platform::{CaptureResult, Microphone};
use zeta_types::voice::{InputDevice, InputDevices};

const UNAVAILABLE: &str = "无法打开麦克风，请检查 Windows 录音权限和输入设备";
const LOST: &str = "麦克风已断开，录音已取消";
const WAIT: Duration = Duration::from_secs(3);

struct Apartment;
impl Apartment {
    fn enter() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

fn allocated(s: PWSTR) -> Result<String> {
    unsafe {
        let value = s.to_string();
        CoTaskMemFree(Some(s.0.cast()));
        Ok(value?)
    }
}

fn devices() -> Result<InputDevices> {
    let _com = Apartment::enter()?;
    unsafe {
        let api: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        let collection = api.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let default_id = api
            .GetDefaultAudioEndpoint(eCapture, eConsole)
            .and_then(|d| d.GetId())
            .and_then(allocated)
            .ok();
        let mut devices = Vec::new();
        for i in 0..collection.GetCount()? {
            let device = collection.Item(i)?;
            let id = allocated(device.GetId()?)?;
            let label = device
                .OpenPropertyStore(STGM_READ)
                .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
                .and_then(|v| PropVariantToStringAlloc(&v))
                .and_then(allocated)
                .unwrap_or_else(|_| format!("麦克风 {}", i + 1));
            devices.push(InputDevice { id, label });
        }
        Ok(InputDevices {
            devices,
            default_id,
        })
    }
}

pub struct Wasapi {
    frames: mpsc::Receiver<Vec<u8>>,
    pending: VecDeque<u8>,
    stop: oneshot::Sender<()>,
    worker: tokio::task::JoinHandle<Result<()>>,
}

fn capture(
    device: Option<String>,
    mut stop: oneshot::Receiver<()>,
    started: oneshot::Sender<()>,
    frames: mpsc::Sender<Vec<u8>>,
) -> Result<()> {
    let _com = Apartment::enter()?;
    unsafe {
        let api: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        let endpoint = match device {
            Some(id) => api.GetDevice(&HSTRING::from(id))?,
            None => api.GetDefaultAudioEndpoint(eCapture, eConsole)?,
        };
        let client: IAudioClient = endpoint.Activate(CLSCTX_INPROC_SERVER, None)?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: 16000,
            nAvgBytesPerSec: 32000,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            1_000_000,
            0,
            &format,
            None,
        )?;
        let source: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        let _ = started.send(());
        loop {
            if frames.is_closed() {
                return client.Stop();
            }
            let finishing = stop.try_recv().is_ok();
            if finishing {
                client.Stop()?;
            }
            while source.GetNextPacketSize()? > 0 {
                let mut data = std::ptr::null_mut();
                let (mut n, mut flags) = (0, 0);
                source.GetBuffer(&mut data, &mut n, &mut flags, None, None)?;
                if n == 0 {
                    break;
                }
                let len = n as usize * 2;
                let bytes = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    vec![0; len]
                } else {
                    std::slice::from_raw_parts(data, len).to_vec()
                };
                source.ReleaseBuffer(n)?;
                if frames.blocking_send(bytes).is_err() {
                    return Ok(());
                }
            }
            if finishing {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }
}

impl Microphone for Wasapi {
    async fn input_devices() -> CaptureResult<InputDevices> {
        tokio::task::spawn_blocking(devices)
            .await
            .map_err(|_| UNAVAILABLE)?
            .map_err(|_| UNAVAILABLE)
    }
    async fn start(device: Option<&InputDevice>) -> CaptureResult<Self> {
        let id = device.map(|d| d.id.clone());
        let (tx, frames) = mpsc::channel(32);
        let (stop, rx) = oneshot::channel();
        let (started, ready) = oneshot::channel();
        let worker = tokio::task::spawn_blocking(move || capture(id, rx, started, tx));
        timeout(WAIT, ready)
            .await
            .map_err(|_| UNAVAILABLE)?
            .map_err(|_| UNAVAILABLE)?;
        Ok(Self {
            frames,
            pending: VecDeque::new(),
            stop,
            worker,
        })
    }
    async fn read(&mut self, dst: &mut [u8], _: bool) -> CaptureResult<usize> {
        if self.pending.is_empty() {
            self.pending = timeout(WAIT, self.frames.recv())
                .await
                .map_err(|_| LOST)?
                .ok_or(LOST)?
                .into();
        }
        let n = dst.len().min(self.pending.len());
        for (d, b) in dst.iter_mut().zip(self.pending.drain(..n)) {
            *d = b;
        }
        Ok(n)
    }
    async fn finish(mut self, pcm: &mut Vec<u8>, remaining: usize) -> CaptureResult<()> {
        let end = pcm.len().saturating_add(remaining);
        self.stop.send(()).map_err(|_| LOST)?;
        pcm.extend(self.pending.into_iter().take(remaining));
        timeout(WAIT, async {
            while let Some(chunk) = self.frames.recv().await {
                pcm.extend(chunk.into_iter().take(end - pcm.len()));
            }
            self.worker.await.map_err(|_| LOST)?.map_err(|_| LOST)
        })
        .await
        .map_err(|_| LOST)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires an enabled Windows recording endpoint"]
    async fn selected_device_records_and_respects_stop_limit() {
        let list = Wasapi::input_devices().await.unwrap();
        let default = list
            .devices
            .iter()
            .find(|d| Some(&d.id) == list.default_id.as_ref())
            .unwrap();
        let mut mic = Wasapi::start(Some(default)).await.unwrap();
        let mut buf = [0; 327];
        let mut n = 0;
        while n < 3200 {
            n += mic.read(&mut buf, n != 0).await.unwrap();
        }
        let mut tail = vec![];
        mic.finish(&mut tail, 13).await.unwrap();
        assert!(tail.len() <= 13);
        let _another = Wasapi::start(None).await.unwrap();
    }
}
