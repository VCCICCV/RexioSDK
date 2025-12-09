use anyhow::{anyhow, Result};
use bytes::Bytes;
use std::time::Instant;

/// Supported PCM sample formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    S16LE,
    S24LE,
    S32LE,
    F32LE,
}

impl SampleFormat {
    pub fn bytes_per_sample(self) -> usize {
        match self {
            SampleFormat::S16LE => 2,
            SampleFormat::S24LE => 3,
            SampleFormat::S32LE | SampleFormat::F32LE => 4,
        }
    }

    #[cfg(feature = "gst")]
    pub fn gst_caps_str(self) -> &'static str {
        match self {
            SampleFormat::S16LE => "S16LE",
            SampleFormat::S24LE => "S24LE",
            SampleFormat::S32LE => "S32LE",
            SampleFormat::F32LE => "F32LE",
        }
    }

    pub fn from_str(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "s16" | "s16le" => Ok(SampleFormat::S16LE),
            "s24" | "s24le" => Ok(SampleFormat::S24LE),
            "s32" | "s32le" => Ok(SampleFormat::S32LE),
            "f32" | "f32le" | "float32" => Ok(SampleFormat::F32LE),
            other => Err(anyhow!("unknown sample format {}", other)),
        }
    }
}

/// Audio data block with metadata.
#[derive(Debug, Clone)]
pub struct AudioChunk {
    pub data: Bytes,
    pub sample_rate: u32,
    pub channels: u16,
    pub format: SampleFormat,
    pub timestamp: Instant,
    pub duration_ms: f32,
}

pub trait Lifecycle {
    fn initialize(&self) -> Result<()>;
    fn start(&self) -> Result<()>;
    fn close(&self) -> Result<()>;
    fn shutdown(&self) -> Result<()>;
}

pub trait MicrophoneDriver: Lifecycle + Send + Sync {
    fn next_chunk(&self, timeout_ms: u64, target_format: Option<SampleFormat>) -> Result<AudioChunk>;
    fn set_volume(&self, hardware: Option<u8>, software_gain: Option<f32>) -> Result<()>;
}

pub trait SpeakerDriver: Lifecycle + Send + Sync {
    fn play_chunk(&self, chunk: AudioChunk) -> Result<()>;
    fn flush(&self) -> Result<()>;
    fn set_volume(&self, hardware: Option<u8>, software_gain: Option<f32>) -> Result<()>;
}
