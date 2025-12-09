use anyhow::Result;
use std::time::Instant;

/// 统一的生命周期接口，保持与音频域一致。
pub trait Lifecycle {
    fn initialize(&self) -> Result<()>;
    fn start(&self) -> Result<()>;
    fn close(&self) -> Result<()>;
    fn shutdown(&self) -> Result<()>;
}

/// IMU 单帧数据，采用常见的线加速度/角速度/四元数。
#[derive(Debug, Clone)]
pub struct ImuSample {
    pub timestamp: Instant,
    pub acceleration: [f32; 3],
    pub angular_velocity: [f32; 3],
    pub orientation: [f32; 4], // w, x, y, z
    pub magnetic_field: Option<[f32; 3]>,
    pub temperature: Option<f32>,
}

pub trait ImuDriver: Lifecycle + Send + Sync {
    fn next_sample(&self, timeout_ms: u64) -> Result<ImuSample>;
}
