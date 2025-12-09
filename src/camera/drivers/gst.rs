use crate::camera::config::DriverConfig;
use crate::camera::types::{CameraDriver, Frame, Lifecycle, PixelFormat};
use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use crossbeam_channel::{bounded, Receiver, Sender};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use serde::Deserialize;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, error, info};

#[derive(Debug, Clone, Deserialize)]
struct GstCamSettings {
    /// 完整 pipeline；未指定时自动生成 v4l2src + videoconvert。
    pipeline: Option<String>,
    device: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    format: Option<String>, // RGB/BGR/GRAY/YUYV/NV12
}

enum Ctrl {
    Stop,
}

pub struct GstCameraDriver {
    settings: GstCamSettings,
    rx: Receiver<Frame>,
    tx: Sender<Frame>,
    ctrl_tx: Sender<Ctrl>,
    ctrl_rx: Receiver<Ctrl>,
    handle: Mutex<Option<JoinHandle<()>>>,
    running: AtomicBool,
}

impl GstCameraDriver {
    pub fn new(cfg: &DriverConfig) -> Result<Self> {
        let settings: GstCamSettings = cfg
            .settings
            .clone()
            .try_into()
            .map_err(|e| anyhow!("GStreamer 相机配置错误: {e}"))?;
        let (tx, rx) = bounded(8);
        let (ctrl_tx, ctrl_rx) = bounded(2);
        Ok(Self {
            settings,
            rx,
            tx,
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
        let device = self.settings.device.clone().unwrap_or_else(|| "/dev/video0".to_string());
        let fmt = self
            .settings
            .format
            .as_deref()
            .map(PixelFormat::from_str)
            .transpose()?
            .unwrap_or(PixelFormat::Rgb8);
        let width = self.settings.width.unwrap_or(640);
        let height = self.settings.height.unwrap_or(480);
        let caps = format!(
            "video/x-raw,format={},width={},height={}",
            to_caps(fmt),
            width,
            height
        );
        Ok(format!(
            "v4l2src device={} ! videoconvert ! {caps} ! queue leaky=2 max-size-buffers=8 ! appsink name=sink emit-signals=false sync=false max-buffers=8 drop=true",
            device
        ))
    }
}

fn to_caps(fmt: PixelFormat) -> &'static str {
    match fmt {
        PixelFormat::Rgb8 => "RGB",
        PixelFormat::Bgr8 => "BGR",
        PixelFormat::Gray8 => "GRAY8",
        PixelFormat::Yuyv => "YUY2",
        PixelFormat::Nv12 => "NV12",
        PixelFormat::Mjpeg => "MJPG",
        PixelFormat::Depth16 => "GRAY16_LE",
    }
}

impl Lifecycle for GstCameraDriver {
    fn initialize(&self) -> Result<()> {
        info!("初始化 GStreamer 相机 {:?}", self.settings);
        Ok(())
    }

    fn start(&self) -> Result<()> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let pipeline_str = self.pipeline_str()?;
        let tx = self.tx.clone();
        let ctrl_rx = self.ctrl_rx.clone();
        let handle = thread::Builder::new()
            .name("cam-gst".into())
            .spawn(move || {
                if let Err(err) = run_loop(pipeline_str, tx, ctrl_rx) {
                    error!("GStreamer 相机线程退出: {err:?}");
                }
            })
            .map_err(|e| {
                self.running.store(false, Ordering::SeqCst);
                e
            })?;
        *self.handle.lock() = Some(handle);
        Ok(())
    }

    fn close(&self) -> Result<()> {
        if !self.running.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        let _ = self.ctrl_tx.send(Ctrl::Stop);
        if let Some(handle) = self.handle.lock().take() {
            let _ = handle.join();
        }
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        self.close()
    }
}

impl CameraDriver for GstCameraDriver {
    fn next_frame(&self, timeout_ms: u64) -> Result<Frame> {
        use crossbeam_channel::RecvTimeoutError;
        match self.rx.recv_timeout(Duration::from_millis(timeout_ms)) {
            Ok(f) => Ok(f),
            Err(RecvTimeoutError::Timeout) => Err(anyhow!("GStreamer 超时 {}ms", timeout_ms)),
            Err(RecvTimeoutError::Disconnected) => Err(anyhow!("GStreamer 线程已退出")),
        }
    }
}

fn run_loop(pipeline_str: String, tx: Sender<Frame>, ctrl_rx: Receiver<Ctrl>) -> Result<()> {
    let pipeline = gst::parse_launch(&pipeline_str)
        .with_context(|| format!("解析 pipeline: {pipeline_str}"))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| anyhow!("不是 Pipeline"))?;
    let sink = pipeline
        .by_name("sink")
        .ok_or_else(|| anyhow!("appsink name=sink 缺失"))?
        .dynamic_cast::<gst_app::AppSink>()
        .map_err(|_| anyhow!("sink 不是 AppSink"))?;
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
                let caps = sample.caps().context("sample 缺少 caps")?;
                let s = caps.structure(0).context("caps 无结构")?;
                let width: u32 = s.get::<i32>("width").ok().map(|v| v as u32).unwrap_or(0);
                let height: u32 = s.get::<i32>("height").ok().map(|v| v as u32).unwrap_or(0);
                let fmt_str = s
                    .get::<&str>("format")
                    .map(|v| v.to_string())
                    .unwrap_or_else(|_| "RGB".to_string());
                let fmt = PixelFormat::from_str(&fmt_str).unwrap_or(PixelFormat::Rgb8);

                let buffer = sample.buffer().context("sample 缺少 buffer")?;
                let map = buffer.map_readable().context("映射 buffer 失败")?;
                let frame = Frame {
                    data: Bytes::copy_from_slice(map.as_slice()),
                    width,
                    height,
                    format: fmt,
                    timestamp: Instant::now(),
                };
                let _ = tx.send(frame);
            }
            None => continue,
        }
    }
    pipeline.set_state(gst::State::Null)?;
    Ok(())
}
