use crate::camera::config::DriverConfig;
use crate::camera::types::{CameraDriver, Frame, Lifecycle, PixelFormat};
use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use crossbeam_channel::{bounded, Receiver, Sender};
use serde::Deserialize;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, error, info};
use v4l::buffer::Type;
use v4l::io::mmap::Stream as MmapStream;
use v4l::io::traits::CaptureStream;
use v4l::video::Capture;
use v4l::{Device, FourCC, Fraction};

#[derive(Debug, Clone, Deserialize)]
struct V4l2Settings {
    /// 设备路径，如 /dev/video0
    device: String,
    /// 目标宽度
    width: u32,
    /// 目标高度
    height: u32,
    /// 像素格式（RGB/YUYV/NV12/MJPG 等）
    #[serde(default = "default_format")]
    pixel_format: String,
    /// 帧率（可选）
    fps: Option<u32>,
}

fn default_format() -> String {
    "YUYV".to_string()
}

enum CtrlMsg {
    Stop,
}

pub struct V4l2CameraDriver {
    settings: V4l2Settings,
    rx: Receiver<Frame>,
    tx: Sender<Frame>,
    ctrl_tx: Sender<CtrlMsg>,
    ctrl_rx: Receiver<CtrlMsg>,
    handle: Mutex<Option<JoinHandle<()>>>,
    running: AtomicBool,
}

impl V4l2CameraDriver {
    pub fn new(cfg: &DriverConfig) -> Result<Self> {
        let settings: V4l2Settings = cfg
            .settings
            .clone()
            .try_into()
            .map_err(|e| anyhow!("V4L2 配置错误: {e}"))?;
        let (tx, rx) = bounded(4);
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

    fn spawn_worker(&self) -> Result<()> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let settings = self.settings.clone();
        let tx = self.tx.clone();
        let ctrl_rx = self.ctrl_rx.clone();
        let handle = thread::Builder::new()
            .name("cam-v4l2".into())
            .spawn(move || {
                if let Err(err) = run_capture(settings, tx, ctrl_rx) {
                    error!("V4L2 采集线程退出: {err:?}");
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

fn run_capture(settings: V4l2Settings, tx: Sender<Frame>, ctrl_rx: Receiver<CtrlMsg>) -> Result<()> {
    let dev = Device::with_path(&settings.device)
        .with_context(|| format!("打开设备 {}", settings.device))?;

    let fourcc = parse_fourcc(&settings.pixel_format)
        .ok_or_else(|| anyhow!("不支持的像素格式 {}", settings.pixel_format))?;
    let mut fmt = dev.format()?;
    fmt.width = settings.width;
    fmt.height = settings.height;
    fmt.fourcc = fourcc;
    dev.set_format(&fmt)?;
    if let Some(fps) = settings.fps {
        let mut parm = dev.params()?;
        parm.interval = Fraction::new(1, fps);
        dev.set_params(&parm)?;
    }
    info!(
        "V4L2 start {} {}x{} {:?}",
        settings.device, fmt.width, fmt.height, fmt.fourcc
    );

    let mut stream = MmapStream::with_buffers(&dev, Type::VideoCapture, 4)
        .context("创建 mmap 流失败")?;

    loop {
        if ctrl_rx.try_recv().is_ok() {
            break;
        }
        match CaptureStream::next(&mut stream) {
            Ok((data, _meta)) => {
                let Some(pixfmt) = map_fourcc(fmt.fourcc) else {
                    continue;
                };
                let frame = Frame {
                    data: Bytes::copy_from_slice(&data),
                    width: fmt.width,
                    height: fmt.height,
                    format: pixfmt,
                    timestamp: Instant::now(),
                };
                let _ = tx.send(frame);
            }
            Err(err) => {
                error!("读取帧失败: {err}");
                break;
            }
        }
    }
    Ok(())
}

fn map_fourcc(fourcc: FourCC) -> Option<PixelFormat> {
    match fourcc.str().ok()? {
        "RGB3" => Some(PixelFormat::Rgb8),
        "BGR3" => Some(PixelFormat::Bgr8),
        "GREY" => Some(PixelFormat::Gray8),
        "YUYV" => Some(PixelFormat::Yuyv),
        "NV12" => Some(PixelFormat::Nv12),
        "MJPG" => Some(PixelFormat::Mjpeg),
        _ => None,
    }
}

impl Lifecycle for V4l2CameraDriver {
    fn initialize(&self) -> Result<()> {
        // 仅验证配置
        parse_fourcc(&self.settings.pixel_format)
            .ok_or_else(|| anyhow!("不支持的像素格式 {}", self.settings.pixel_format))?;
        Ok(())
    }

    fn start(&self) -> Result<()> {
        debug!("启动 V4L2 相机 {}", self.settings.device);
        self.spawn_worker()
    }

    fn close(&self) -> Result<()> {
        if !self.running.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        let _ = self.ctrl_tx.send(CtrlMsg::Stop);
        if let Some(handle) = self.handle.lock().take() {
            let _ = handle.join();
        }
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        self.close()
    }
}

fn parse_fourcc(fmt: &str) -> Option<FourCC> {
    let s = fmt.to_ascii_uppercase();
    let bytes = s.as_bytes();
    let mut arr = [b' '; 4];
    for (i, b) in bytes.iter().take(4).enumerate() {
        arr[i] = *b;
    }
    Some(FourCC::new(&arr))
}

impl CameraDriver for V4l2CameraDriver {
    fn next_frame(&self, timeout_ms: u64) -> Result<Frame> {
        use crossbeam_channel::RecvTimeoutError;
        match self.rx.recv_timeout(Duration::from_millis(timeout_ms)) {
            Ok(f) => Ok(f),
            Err(RecvTimeoutError::Timeout) => Err(anyhow!("V4L2 超时 {}ms", timeout_ms)),
            Err(RecvTimeoutError::Disconnected) => Err(anyhow!("V4L2 线程已退出")),
        }
    }
}
