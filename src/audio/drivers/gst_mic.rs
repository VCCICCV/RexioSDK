use crate::audio::config::DriverConfig;
use crate::audio::types::{AudioChunk, Lifecycle, MicrophoneDriver, SampleFormat};
use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use crossbeam_channel::{bounded, Receiver, Sender};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use serde::Deserialize;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, error, info};

#[derive(Debug, Clone, Deserialize)]
struct GstMicSettings {
    /// Full pipeline string; must end with `appsink name=sink`
    pipeline: Option<String>,
    /// Optional device when auto-building pipeline
    device: Option<String>,
    sample_rate: Option<u32>,
    channels: Option<u16>,
    format: Option<String>,
}

enum Ctrl {
    Stop,
}

pub struct GstMicrophoneDriver {
    settings: GstMicSettings,
    tx: Sender<AudioChunk>,
    rx: Receiver<AudioChunk>,
    ctrl_tx: Sender<Ctrl>,
    ctrl_rx: Receiver<Ctrl>,
    handle: Mutex<Option<JoinHandle<()>>>,
    running: AtomicBool,
}

impl GstMicrophoneDriver {
    pub fn new(cfg: &DriverConfig) -> Result<Self> {
        let settings: GstMicSettings = cfg
            .settings
            .clone()
            .try_into()
            .map_err(|e| anyhow!("invalid gst mic settings: {e}"))?;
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
        })
    }

    fn pipeline_str(&self) -> Result<String> {
        if let Some(p) = &self.settings.pipeline {
            return Ok(p.clone());
        }
        let device = self.settings.device.clone().unwrap_or_else(|| "auto".to_string());
        let format = self
            .settings
            .format
            .as_deref()
            .map(SampleFormat::from_str)
            .transpose()?
            .unwrap_or(SampleFormat::S16LE);
        let channels = self.settings.channels.unwrap_or(1);
        let rate = self.settings.sample_rate.unwrap_or(16_000);
        let caps = format!(
            "audio/x-raw,format={},channels={},rate={}",
            format.gst_caps_str(),
            channels,
            rate
        );
        Ok(format!(
            "pulsesrc device={} ! {caps} ! queue leaky=2 max-size-buffers=16 ! appsink name=sink emit-signals=false sync=false max-buffers=16 drop=true",
            device
        ))
    }
}

fn extract_info(sample: &gst::Sample, fallback_rate: Option<u32>, fallback_channels: Option<u16>, fallback_format: Option<SampleFormat>) -> Result<(u32, u16, SampleFormat)> {
    let caps = sample.caps().context("no caps on sample")?;
    let s = caps.structure(0).context("caps structure missing")?;
    let rate = s.get::<i32>("rate").ok().map(|v| v as u32).or(fallback_rate).ok_or_else(|| anyhow!("rate missing"))?;
    let channels = s
        .get::<i32>("channels")
        .ok()
        .map(|v| v as u16)
        .or(fallback_channels)
        .ok_or_else(|| anyhow!("channels missing"))?;
    let format_str = s
        .get::<&str>("format")
        .map(|s| s.to_string())
        .ok()
        .or_else(|| fallback_format.map(|f| f.gst_caps_str().to_string()))
        .ok_or_else(|| anyhow!("format missing"))?;
    let fmt = SampleFormat::from_str(&format_str)?;
    Ok((rate, channels, fmt))
}

impl Lifecycle for GstMicrophoneDriver {
    fn initialize(&self) -> Result<()> {
        info!("gst mic init {:?}", self.settings);
        Ok(())
    }

    fn start(&self) -> Result<()> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let pipeline_str = self.pipeline_str()?;
        let tx = self.tx.clone();
        let ctrl_rx = self.ctrl_rx.clone();
        let rate_hint = self.settings.sample_rate;
        let ch_hint = self.settings.channels;
        let fmt_hint = self
            .settings
            .format
            .as_deref()
            .map(SampleFormat::from_str)
            .transpose()?;
        let handle = thread::Builder::new()
            .name("gst-mic".into())
            .spawn(move || {
                if let Err(err) = run_gst_loop(
                    pipeline_str,
                    tx,
                    ctrl_rx,
                    rate_hint,
                    ch_hint,
                    fmt_hint,
                ) {
                    error!("gst mic worker error: {err:?}");
                }
            })
            .map_err(|e| {
                self.running.store(false, Ordering::SeqCst);
                e
            })?;
        *self.handle.lock().unwrap() = Some(handle);
        Ok(())
    }

    fn close(&self) -> Result<()> {
        if !self.running.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        let _ = self.ctrl_tx.send(Ctrl::Stop);
        if let Some(handle) = self.handle.lock().unwrap().take() {
            let _ = handle.join();
        }
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        self.close()
    }
}

impl MicrophoneDriver for GstMicrophoneDriver {
    fn next_chunk(&self, timeout_ms: u64, _target_format: Option<SampleFormat>) -> Result<AudioChunk> {
        use crossbeam_channel::RecvTimeoutError;
        match self.rx.recv_timeout(Duration::from_millis(timeout_ms)) {
            Ok(chunk) => Ok(chunk),
            Err(RecvTimeoutError::Timeout) => Err(anyhow!("gst mic timeout")),
            Err(RecvTimeoutError::Disconnected) => Err(anyhow!("gst mic stopped")),
        }
    }

    fn set_volume(&self, _hardware: Option<u8>, _software_gain: Option<f32>) -> Result<()> {
        // rely on upstream volume; not implemented for simplicity
        Ok(())
    }
}

fn run_gst_loop(
    pipeline_str: String,
    tx: Sender<AudioChunk>,
    ctrl_rx: Receiver<Ctrl>,
    rate_hint: Option<u32>,
    ch_hint: Option<u16>,
    fmt_hint: Option<SampleFormat>,
) -> Result<()> {
    let pipeline = gst::parse_launch(&pipeline_str)
        .with_context(|| format!("parse pipeline: {pipeline_str}"))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| anyhow!("pipeline is not a gst::Pipeline"))?;
    let sink = pipeline
        .by_name("sink")
        .ok_or_else(|| anyhow!("appsink name=sink missing"))?
        .dynamic_cast::<gst_app::AppSink>()
        .map_err(|_| anyhow!("element sink is not AppSink"))?;
    sink.set_property("emit-signals", &false)?;
    sink.set_property("sync", &false)?;

    pipeline.set_state(gst::State::Playing)?;
    let pull_timeout = Duration::from_millis(50);
    loop {
        if ctrl_rx.try_recv().is_ok() {
            break;
        }
        match sink.try_pull_sample(pull_timeout) {
            Some(sample) => {
                let buffer = sample.buffer().context("sample buffer missing")?;
                let map = buffer.map_readable().context("map buffer")?;
                let (rate, channels, fmt) = extract_info(&sample, rate_hint, ch_hint, fmt_hint)?;
                let frames = buffer
                    .duration()
                    .map(|d| d.nseconds() as f32 / 1_000_000_000f32 * rate as f32)
                    .unwrap_or_default();
                let duration_ms = (frames / rate as f32) * 1000.0;
                let chunk = AudioChunk {
                    data: Bytes::copy_from_slice(map.as_slice()),
                    sample_rate: rate,
                    channels,
                    format: fmt,
                    timestamp: Instant::now(),
                    duration_ms,
                };
                let _ = tx.send(chunk);
            }
            None => continue,
        }
    }
    pipeline.set_state(gst::State::Null)?;
    Ok(())
}
