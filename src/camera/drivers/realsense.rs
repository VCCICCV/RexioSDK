use crate::camera::config::DriverConfig;
use crate::camera::types::{DepthCameraDriver, Frame, Lifecycle, PixelFormat};
use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use crossbeam_channel::{bounded, Receiver, Sender};
use realsense_rust::prelude::*;
use realsense_rust::{Config, Pipeline, PipelineProfile, StreamKind, Format};
use serde::Deserialize;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, error, info};

#[derive(Debug, Clone, Deserialize)]
struct RsSettings {
    serial: Option<String>,
    #[serde(default = "default_width")]
    width: u32,
    #[serde(default = "default_height")]
    height: u32,
    #[serde(default = "default_fps")]
    fps: u32,
}

fn default_width() -> u32 {
    640
}
fn default_height() -> u32 {
    480
}
fn default_fps() -> u32 {
    30
}

enum Ctrl {
    Stop,
}

pub struct RealsenseDriver {
    settings: RsSettings,
    rgb_rx: Receiver<Frame>,
    depth_rx: Receiver<Frame>,
    rgb_tx: Sender<Frame>,
    depth_tx: Sender<Frame>,
    ctrl_tx: Sender<Ctrl>,
    ctrl_rx: Receiver<Ctrl>,
    handle: Mutex<Option<JoinHandle<()>>>,
    running: AtomicBool,
}

impl RealsenseDriver {
    pub fn new(cfg: &DriverConfig) -> Result<Self> {
        let settings: RsSettings = cfg
            .settings
            .clone()
            .try_into()
            .map_err(|e| anyhow!("RealSense 配置错误: {e}"))?;
        let (rgb_tx, rgb_rx) = bounded(4);
        let (depth_tx, depth_rx) = bounded(4);
        let (ctrl_tx, ctrl_rx) = bounded(2);
        Ok(Self {
            settings,
            rgb_rx,
            depth_rx,
            rgb_tx,
            depth_tx,
            ctrl_tx,
            ctrl_rx,
            handle: Mutex::new(None),
            running: AtomicBool::new(false),
        })
    }

    fn spawn_worker(&self) -> Result<()> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let settings = self.settings.clone();
        let rgb_tx = self.rgb_tx.clone();
        let depth_tx = self.depth_tx.clone();
        let ctrl_rx = self.ctrl_rx.clone();
        let handle = thread::Builder::new()
            .name("cam-realsense".into())
            .spawn(move || {
                if let Err(err) = run_loop(settings, rgb_tx, depth_tx, ctrl_rx) {
                    error!("RealSense 线程退出: {err:?}");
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

fn run_loop(
    settings: RsSettings,
    rgb_tx: Sender<Frame>,
    depth_tx: Sender<Frame>,
    ctrl_rx: Receiver<Ctrl>,
) -> Result<()> {
    let pipeline = Pipeline::new()?;
    let mut config = Config::new();
    config.enable_stream(
        StreamKind::Depth,
        None,
        settings.width,
        settings.height,
        Format::Z16,
        settings.fps,
    );
    config.enable_stream(
        StreamKind::Color,
        None,
        settings.width,
        settings.height,
        Format::Rgb8,
        settings.fps,
    );
    if let Some(serial) = &settings.serial {
        config.enable_device(serial)?;
    }

    let profile: PipelineProfile = pipeline
        .start(Some(config))
        .context("启动 RealSense 管线失败")?;
    info!(
        "RealSense 已启动 serial={:?} {}x{}@{}",
        settings.serial, settings.width, settings.height, settings.fps
    );

    loop {
        if ctrl_rx.try_recv().is_ok() {
            break;
        }
        let frameset = pipeline.wait(None)?;

        if let Some(depth) = frameset.depth_frame() {
            let data = depth.data();
            let frame = Frame {
                data: Bytes::copy_from_slice(data),
                width: depth.width() as u32,
                height: depth.height() as u32,
                format: PixelFormat::Depth16,
                timestamp: Instant::now(),
            };
            let _ = depth_tx.send(frame);
        }

        if let Some(color) = frameset.color_frame() {
            let data = color.data();
            let frame = Frame {
                data: Bytes::copy_from_slice(data),
                width: color.width() as u32,
                height: color.height() as u32,
                format: PixelFormat::Rgb8,
                timestamp: Instant::now(),
            };
            let _ = rgb_tx.send(frame);
        }
    }

    pipeline.stop(profile)?;
    Ok(())
}

impl Lifecycle for RealsenseDriver {
    fn initialize(&self) -> Result<()> {
        // 仅验证分辨率，避免无相机时阻塞。
        if self.settings.width == 0 || self.settings.height == 0 {
            return Err(anyhow!("分辨率非法"));
        }
        Ok(())
    }

    fn start(&self) -> Result<()> {
        debug!("启动 RealSense");
        self.spawn_worker()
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

impl DepthCameraDriver for RealsenseDriver {
    fn next_rgb_frame(&self, timeout_ms: u64) -> Result<Frame> {
        use crossbeam_channel::RecvTimeoutError;
        match self
            .rgb_rx
            .recv_timeout(Duration::from_millis(timeout_ms))
        {
            Ok(f) => Ok(f),
            Err(RecvTimeoutError::Timeout) => Err(anyhow!("RealSense RGB 超时 {}ms", timeout_ms)),
            Err(RecvTimeoutError::Disconnected) => Err(anyhow!("RealSense 线程已退出")),
        }
    }

    fn next_depth_frame(&self, timeout_ms: u64) -> Result<Frame> {
        use crossbeam_channel::RecvTimeoutError;
        match self
            .depth_rx
            .recv_timeout(Duration::from_millis(timeout_ms))
        {
            Ok(f) => Ok(f),
            Err(RecvTimeoutError::Timeout) => Err(anyhow!("RealSense Depth 超时 {}ms", timeout_ms)),
            Err(RecvTimeoutError::Disconnected) => Err(anyhow!("RealSense 线程已退出")),
        }
    }
}
