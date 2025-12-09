use crate::audio::config::DriverConfig;
use crate::audio::types::{AudioChunk, Lifecycle, SampleFormat, SpeakerDriver};
use anyhow::{anyhow, Context, Result};
use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};
use crossbeam_channel::{bounded, Receiver, Sender};
use parking_lot::Mutex;
use serde::Deserialize;
use std::sync::Arc;
use alsa::nix::Error as AlsaErr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tracing::{debug, error, info};

#[derive(Debug, Clone, Deserialize)]
struct AlsaSpeakerSettings {
    device: String,
    sample_rate: u32,
    channels: u16,
    #[serde(default = "default_format")]
    sample_format: String,
    #[serde(default = "default_period_frames")]
    period_frames: u32,
    #[serde(default = "default_buffer_frames")]
    buffer_frames: u32,
}

fn default_format() -> String {
    "s16le".to_string()
}
fn default_period_frames() -> u32 {
    480
}
fn default_buffer_frames() -> u32 {
    4096
}

enum SpkMsg {
    Stop,
}

pub struct AlsaSpeakerDriver {
    settings: AlsaSpeakerSettings,
    tx: Sender<AudioChunk>,
    rx: Receiver<AudioChunk>,
    ctrl_tx: Sender<SpkMsg>,
    ctrl_rx: Receiver<SpkMsg>,
    handle: Mutex<Option<JoinHandle<()>>>,
    running: AtomicBool,
    software_gain: Arc<Mutex<f32>>,
}

impl AlsaSpeakerDriver {
    pub fn new(cfg: &DriverConfig) -> Result<Self> {
        let settings: AlsaSpeakerSettings = cfg
            .settings
            .clone()
            .try_into()
            .map_err(|e| anyhow!("invalid ALSA speaker settings: {e}"))?;
        let (tx, rx) = bounded(64);
        let (ctrl_tx, ctrl_rx) = bounded(4);
        Ok(Self {
            settings,
            tx,
            rx,
            ctrl_tx,
            ctrl_rx,
            handle: Mutex::new(None),
            running: AtomicBool::new(false),
            software_gain: Arc::new(Mutex::new(1.0)),
        })
    }

    fn spawn_worker(&self) -> Result<()> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let settings = self.settings.clone();
        let rx = self.rx.clone();
        let ctrl_rx = self.ctrl_rx.clone();
        let gain = self.software_gain.clone();
        let handle = thread::Builder::new()
            .name("alsa-speaker".into())
            .spawn(move || {
                if let Err(err) = run_playback(settings, rx, ctrl_rx, gain) {
                    error!("alsa speaker worker error: {err:?}");
                }
            })
            .map_err(|e| {
                self.running.store(false, Ordering::SeqCst);
                e
            })?;
        *self.handle.lock() = Some(handle);
        Ok(())
    }
}

fn run_playback(
    settings: AlsaSpeakerSettings,
    rx: Receiver<AudioChunk>,
    ctrl_rx: Receiver<SpkMsg>,
    gain: Arc<Mutex<f32>>,
) -> Result<()> {
    let pcm = PCM::new(&settings.device, Direction::Playback, false)
        .with_context(|| format!("open playback device {}", settings.device))?;
    let format = SampleFormat::from_str(&settings.sample_format)?;
    if !matches!(format, SampleFormat::S16LE | SampleFormat::F32LE) {
        return Err(anyhow!("ALSA speaker supports S16LE/F32LE only"));
    }
    configure_pcm(&pcm, &settings, format)?;
    let channels = settings.channels as usize;
    let frame_capacity = settings.period_frames as usize;
    match format {
        SampleFormat::S16LE => {
            let io = pcm.io_i16()?;
            let mut buf = vec![0i16; frame_capacity * channels];
            loop {
                if ctrl_rx.try_recv().is_ok() {
                    break;
                }
                let chunk = rx.recv_timeout(Duration::from_millis(100));
                let chunk = match chunk {
                    Ok(c) => c,
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                };
                if chunk.sample_rate != settings.sample_rate || chunk.channels != settings.channels {
                    error!("chunk format mismatch, dropping");
                    continue;
                }
                let samples = chunk.data.chunks_exact(2);
                let mut idx = 0;
                let gain = *gain.lock();
                for s in samples {
                    if idx >= buf.len() {
                        break;
                    }
                    let mut val = i16::from_le_bytes([s[0], s[1]]);
                    if (gain - 1.0).abs() > f32::EPSILON {
                        val = (val as f32 * gain)
                            .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                    }
                    buf[idx] = val;
                    idx += 1;
                }
                let frames = idx / channels;
                if frames == 0 {
                    continue;
                }
                match io.writei(&buf[..frames * channels]) {
                    Ok(_) => {}
                    Err(err) => {
                        if err.errno() == AlsaErr::EPIPE {
                            pcm.prepare()?;
                            continue;
                        }
                        error!("alsa write error: {err}");
                        break;
                    }
                }
            }
        }
        SampleFormat::F32LE => {
            let io = pcm.io_f32()?;
            let mut buf = vec![0f32; frame_capacity * channels];
            loop {
                if ctrl_rx.try_recv().is_ok() {
                    break;
                }
                let chunk = rx.recv_timeout(Duration::from_millis(100));
                let chunk = match chunk {
                    Ok(c) => c,
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                };
                if chunk.sample_rate != settings.sample_rate || chunk.channels != settings.channels {
                    error!("chunk format mismatch, dropping");
                    continue;
                }
                let samples = chunk.data.chunks_exact(4);
                let mut idx = 0;
                let gain = *gain.lock();
                for s in samples {
                    if idx >= buf.len() {
                        break;
                    }
                    let mut val = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                    if (gain - 1.0).abs() > f32::EPSILON {
                        val *= gain;
                    }
                    buf[idx] = val;
                    idx += 1;
                }
                let frames = idx / channels;
                if frames == 0 {
                    continue;
                }
                match io.writei(&buf[..frames * channels]) {
                    Ok(_) => {}
                    Err(err) => {
                        if err.errno() == AlsaErr::EPIPE {
                            pcm.prepare()?;
                            continue;
                        }
                        error!("alsa write error: {err}");
                        break;
                    }
                }
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn configure_pcm(pcm: &PCM, settings: &AlsaSpeakerSettings, format: SampleFormat) -> Result<()> {
    let hwp = HwParams::any(pcm)?;
    hwp.set_channels(settings.channels as u32)?;
    let alsa_format = match format {
        SampleFormat::S16LE => Format::s16(),
        SampleFormat::F32LE => Format::float(),
        SampleFormat::S32LE => Format::s32(),
        SampleFormat::S24LE => Format::s24(),
    };
    hwp.set_format(alsa_format)?;
    hwp.set_rate(settings.sample_rate, ValueOr::Nearest)?;
    hwp.set_access(Access::RWInterleaved)?;
    hwp.set_period_size(settings.period_frames as alsa::pcm::Frames, ValueOr::Nearest)?;
    hwp.set_buffer_size(settings.buffer_frames as alsa::pcm::Frames)?;
    pcm.hw_params(&hwp)?;
    Ok(())
}

impl Lifecycle for AlsaSpeakerDriver {
    fn initialize(&self) -> Result<()> {
        SampleFormat::from_str(&self.settings.sample_format)?;
        info!(
            "alsa speaker {} @ {}Hz/{}ch {}",
            self.settings.device,
            self.settings.sample_rate,
            self.settings.channels,
            self.settings.sample_format
        );
        Ok(())
    }

    fn start(&self) -> Result<()> {
        debug!("starting alsa speaker {}", self.settings.device);
        self.spawn_worker()
    }

    fn close(&self) -> Result<()> {
        if !self.running.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        let _ = self.ctrl_tx.send(SpkMsg::Stop);
        if let Some(handle) = self.handle.lock().take() {
            let _ = handle.join();
        }
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        self.close()
    }
}

impl SpeakerDriver for AlsaSpeakerDriver {
    fn play_chunk(&self, chunk: AudioChunk) -> Result<()> {
        self.tx
            .send(chunk)
            .map_err(|_| anyhow!("speaker channel closed"))
    }

    fn flush(&self) -> Result<()> {
        // simple flush by waiting a short period for buffer to drain
        std::thread::sleep(Duration::from_millis(50));
        Ok(())
    }

    fn set_volume(&self, _hardware: Option<u8>, software_gain: Option<f32>) -> Result<()> {
        if let Some(gain) = software_gain {
            *self.software_gain.lock() = gain.max(0.0);
        }
        Ok(())
    }
}
