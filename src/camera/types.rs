use anyhow::anyhow;
use anyhow::Result;
use bytes::Bytes;
use std::time::Instant;

/// 简单的像素格式枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgb8,
    Bgr8,
    Gray8,
    Nv12,
    Yuyv,
    Mjpeg,
    Depth16,
}

impl PixelFormat {
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            PixelFormat::Rgb8 => 3,
            PixelFormat::Bgr8 => 3,
            PixelFormat::Gray8 => 1,
            PixelFormat::Nv12 => 1, // 半规划，整体为 1.5byte/px，按 1 便于粗估
            PixelFormat::Yuyv => 2,
            PixelFormat::Mjpeg => 0,
            PixelFormat::Depth16 => 2,
        }
    }

    pub fn from_str(s: &str) -> Result<Self> {
        match s.to_ascii_uppercase().as_str() {
            "RGB" | "RGB8" => Ok(PixelFormat::Rgb8),
            "BGR" | "BGR8" => Ok(PixelFormat::Bgr8),
            "GRAY" | "GRAY8" | "Y8" => Ok(PixelFormat::Gray8),
            "NV12" => Ok(PixelFormat::Nv12),
            "YUYV" | "YUY2" => Ok(PixelFormat::Yuyv),
            "MJPG" | "MJPEG" => Ok(PixelFormat::Mjpeg),
            "Z16" | "DEPTH16" => Ok(PixelFormat::Depth16),
            other => Err(anyhow!("未知像素格式 {other}")),
        }
    }
}

/// 单帧视频数据。
#[derive(Debug, Clone)]
pub struct Frame {
    pub data: Bytes,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub timestamp: Instant,
}

pub trait Lifecycle {
    fn initialize(&self) -> Result<()>;
    fn start(&self) -> Result<()>;
    fn close(&self) -> Result<()>;
    fn shutdown(&self) -> Result<()>;
}

pub trait CameraDriver: Lifecycle + Send + Sync {
    fn next_frame(&self, timeout_ms: u64) -> Result<Frame>;
}

pub trait DepthCameraDriver: Lifecycle + Send + Sync {
    fn next_rgb_frame(&self, timeout_ms: u64) -> Result<Frame>;
    fn next_depth_frame(&self, timeout_ms: u64) -> Result<Frame>;
}
