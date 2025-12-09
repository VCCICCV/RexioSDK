use crate::audio::config::DriverConfig;
use crate::audio::types::{AudioChunk, Lifecycle, MicrophoneDriver, SampleFormat};
use anyhow::{anyhow, Context, Result};
use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};
use bytes::Bytes;
use crossbeam_channel::{bounded, Receiver, Sender};
use alsa::nix::Error as AlsaErr;
use parking_lot::Mutex;
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, error, info};

#[derive(Debug, Clone, Deserialize)]
struct AlsaMicSettings {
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

enum MicMsg {
    Stop,
}

pub struct AlsaMicrophoneDriver {
    settings: AlsaMicSettings,
    data_tx: Sender<AudioChunk>,
    data_rx: Receiver<AudioChunk>,
    ctrl_tx: Sender<MicMsg>,
    ctrl_rx: Receiver<MicMsg>,
    handle: Mutex<Option<JoinHandle<()>>>,
    running: AtomicBool,
    software_gain: Arc<Mutex<f32>>,
}

impl AlsaMicrophoneDriver {
    pub fn new(cfg: &DriverConfig) -> Result<Self> {
        let settings: AlsaMicSettings = cfg
            .settings
            .clone()
            .try_into()
            .map_err(|e| anyhow!("invalid ALSA mic settings: {e}"))?;
        let (data_tx, data_rx) = bounded(64);
        let (ctrl_tx, ctrl_rx) = bounded(4);
        Ok(Self {
            settings,
            data_tx,
            data_rx,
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
        let data_tx = self.data_tx.clone();
        let ctrl_rx = self.ctrl_rx.clone();
        let gain = self.software_gain.clone();
        let handle = thread::Builder::new()
            .name("alsa-mic".into())
            .spawn(move || {
                if let Err(err) = run_capture(settings, data_tx, ctrl_rx, gain) {
                    error!("alsa mic worker error: {err:?}");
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

fn run_capture(
    settings: AlsaMicSettings,
    data_tx: Sender<AudioChunk>,
    ctrl_rx: Receiver<MicMsg>,
    gain: Arc<Mutex<f32>>,
) -> Result<()> {
    let pcm = PCM::new(&settings.device, Direction::Capture, false)
        .with_context(|| format!("open capture device {}", settings.device))?;
    let format = match SampleFormat::from_str(&settings.sample_format) {
        Ok(f) => f,
        Err(e) => return Err(e),
    };
    if !matches!(format, SampleFormat::S16LE | SampleFormat::F32LE) {
        return Err(anyhow!("ALSA mic supports S16LE/F32LE only"));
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
                match io.readi(&mut buf) {
                    Ok(frames) => {
                        let samples = &buf[..frames * channels];
                        let gain = *gain.lock();
                        let mut owned = Vec::with_capacity(samples.len() * 2);
                        if (gain - 1.0).abs() < f32::EPSILON {
                            for s in samples {
                                owned.extend_from_slice(&s.to_le_bytes());
                            }
                        } else {
                            for s in samples {
                                let v = (*s as f32 * gain).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                                owned.extend_from_slice(&v.to_le_bytes());
                            }
                        }
                        let duration_ms =
                            (frames as f32 / settings.sample_rate as f32) * 1000.0;
                        let timestamp = Instant::now();
                        let chunk = AudioChunk {
                            data: Bytes::from(owned),
                            sample_rate: settings.sample_rate,
                            channels: settings.channels,
                            format,
                            timestamp,
                            duration_ms,
                        };
                        if data_tx.send(chunk).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        if err.errno() == AlsaErr::EPIPE {
                            pcm.prepare()?;
                            continue;
                        }
                        error!("alsa read error: {err}");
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
                match io.readi(&mut buf) {
                    Ok(frames) => {
                        let samples = &buf[..frames * channels];
                        let gain = *gain.lock();
                        let mut owned = Vec::with_capacity(samples.len() * 4);
                        if (gain - 1.0).abs() < f32::EPSILON {
                            for s in samples {
                                owned.extend_from_slice(&s.to_le_bytes());
                            }
                        } else {
                            for s in samples {
                                owned.extend_from_slice(&(s * gain).to_le_bytes());
                            }
                        }
                        let duration_ms =
                            (frames as f32 / settings.sample_rate as f32) * 1000.0;
                        let timestamp = Instant::now();
                        let chunk = AudioChunk {
                            data: Bytes::from(owned),
                            sample_rate: settings.sample_rate,
                            channels: settings.channels,
                            format,
                            timestamp,
                            duration_ms,
                        };
                        if data_tx.send(chunk).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        if err.errno() == AlsaErr::EPIPE {
                            pcm.prepare()?;
                            continue;
                        }
                        error!("alsa read error: {err}");
                        break;
                    }
                }
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn configure_pcm(pcm: &PCM, settings: &AlsaMicSettings, format: SampleFormat) -> Result<()> {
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

impl Lifecycle for AlsaMicrophoneDriver {
    fn initialize(&self) -> Result<()> {
        // Validate settings only.
        SampleFormat::from_str(&self.settings.sample_format)?;
        info!(
            "alsa mic {} @ {}Hz/{}ch {}",
            self.settings.device, self.settings.sample_rate, self.settings.channels, self.settings.sample_format
        );
        Ok(())
    }

    fn start(&self) -> Result<()> {
        debug!("starting alsa mic {}", self.settings.device);
        self.spawn_worker()
    }

    fn close(&self) -> Result<()> {
        if !self.running.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        let _ = self.ctrl_tx.send(MicMsg::Stop);
        if let Some(handle) = self.handle.lock().take() {
            let _ = handle.join();
        }
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        self.close()
    }
}

impl MicrophoneDriver for AlsaMicrophoneDriver {
    fn next_chunk(&self, timeout_ms: u64, _target_format: Option<SampleFormat>) -> Result<AudioChunk> {
        use crossbeam_channel::RecvTimeoutError;
        match self.data_rx.recv_timeout(Duration::from_millis(timeout_ms)) {
            Ok(chunk) => Ok(chunk),
            Err(RecvTimeoutError::Timeout) => Err(anyhow!("mic timeout after {}ms", timeout_ms)),
            Err(RecvTimeoutError::Disconnected) => Err(anyhow!("mic worker stopped")),
        }
    }

    fn set_volume(&self, _hardware: Option<u8>, software_gain: Option<f32>) -> Result<()> {
        if let Some(g) = software_gain {
            *self.software_gain.lock() = g.max(0.0);
        }
        Ok(())
    }
}
