use crate::audio::config::DriverConfig;
use crate::audio::types::{AudioChunk, Lifecycle, SampleFormat, SpeakerDriver};
use anyhow::{anyhow, Context, Result};
use crossbeam_channel::{bounded, Receiver, Sender};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tracing::{debug, error, info};

#[derive(Debug, Clone, Deserialize)]
struct GstSpeakerSettings {
    pipeline: Option<String>,
    sample_rate: Option<u32>,
    channels: Option<u16>,
    format: Option<String>,
}

enum Ctrl {
    Stop,
}

pub struct GstSpeakerDriver {
    settings: GstSpeakerSettings,
    tx: Sender<AudioChunk>,
    rx: Receiver<AudioChunk>,
    ctrl_tx: Sender<Ctrl>,
    ctrl_rx: Receiver<Ctrl>,
    handle: Mutex<Option<JoinHandle<()>>>,
    running: AtomicBool,
}

impl GstSpeakerDriver {
    pub fn new(cfg: &DriverConfig) -> Result<Self> {
        let settings: GstSpeakerSettings = cfg
            .settings
            .clone()
            .try_into()
            .map_err(|e| anyhow!("invalid gst speaker settings: {e}"))?;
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
        let fmt = self
            .settings
            .format
            .as_deref()
            .map(SampleFormat::from_str)
            .transpose()?
            .unwrap_or(SampleFormat::S16LE);
        let channels = self.settings.channels.unwrap_or(2);
        let rate = self.settings.sample_rate.unwrap_or(48_000);
        let caps = format!(
            "audio/x-raw,format={},channels={},rate={}",
            fmt.gst_caps_str(),
            channels,
            rate
        );
        Ok(format!(
            "appsrc name=src is-live=true format=time do-timestamp=true caps={caps} ! queue leaky=2 max-size-buffers=64 ! audioconvert ! audioresample ! autoaudiosink sync=false"
        ))
    }
}

impl Lifecycle for GstSpeakerDriver {
    fn initialize(&self) -> Result<()> {
        info!("gst speaker init {:?}", self.settings);
        Ok(())
    }

    fn start(&self) -> Result<()> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let pipeline_str = self.pipeline_str()?;
        let rx = self.rx.clone();
        let ctrl_rx = self.ctrl_rx.clone();
        let handle = thread::Builder::new()
            .name("gst-speaker".into())
            .spawn(move || {
                if let Err(err) = run_loop(pipeline_str, rx, ctrl_rx) {
                    error!("gst speaker worker error: {err:?}");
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

impl SpeakerDriver for GstSpeakerDriver {
    fn play_chunk(&self, chunk: AudioChunk) -> Result<()> {
        self.tx
            .send(chunk)
            .map_err(|_| anyhow!("gst speaker channel closed"))
    }

    fn flush(&self) -> Result<()> {
        std::thread::sleep(Duration::from_millis(20));
        Ok(())
    }

    fn set_volume(&self, _hardware: Option<u8>, _software_gain: Option<f32>) -> Result<()> {
        // expect upstream volume element if needed
        Ok(())
    }
}

fn run_loop(pipeline_str: String, rx: Receiver<AudioChunk>, ctrl_rx: Receiver<Ctrl>) -> Result<()> {
    let pipeline = gst::parse_launch(&pipeline_str)
        .with_context(|| format!("parse pipeline: {pipeline_str}"))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| anyhow!("not a pipeline"))?;
    let src = pipeline
        .by_name("src")
        .ok_or_else(|| anyhow!("appsrc name=src missing"))?
        .dynamic_cast::<gst_app::AppSrc>()
        .map_err(|_| anyhow!("src is not AppSrc"))?;
    src.set_property("is-live", &true)?;
    src.set_property("format", &gst::Format::Time)?;
    pipeline.set_state(gst::State::Playing)?;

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
        let mut buffer = gst::Buffer::with_size(chunk.data.len()).context("alloc buffer")?;
        {
            let mut map = buffer.map_writable().context("map buffer")?;
            map.copy_from_slice(&chunk.data);
        }
        // pts/duration metadata
        {
            let mut buf_ref = buffer.get_mut().expect("buffer unique");
            buf_ref.set_pts(gst::ClockTime::NONE);
            if chunk.duration_ms > 0.0 {
                let nanos = (chunk.duration_ms * 1_000_000.0) as u64;
                buf_ref.set_duration(gst::ClockTime::from_nseconds(nanos));
            }
        }
        if let Err(err) = src.push_buffer(buffer) {
            error!("push buffer error: {err:?}");
            break;
        }
    }
    pipeline.set_state(gst::State::Null)?;
    Ok(())
}
