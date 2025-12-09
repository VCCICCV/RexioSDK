use anyhow::Result;
use std::time::Instant;

/// 控制模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlMode {
    Position,
    Velocity,
    Torque,
    Idle,
}

/// 电机状态
#[derive(Debug, Clone)]
pub struct MotorStatus {
    pub timestamp: Instant,
    pub position: f32,
    pub velocity: f32,
    pub torque: f32,
    pub mode: ControlMode,
    pub node_id: u8,
}

/// 灵巧手快照（6 个手指的状态）
#[derive(Debug, Clone, Default)]
pub struct HandSnapshot {
    pub positions: [Option<f32>; 6],
    pub speeds: [Option<f32>; 6],
    pub torques: [Option<f32>; 6],
    pub temperatures: [Option<f32>; 6],
    pub faults: [u8; 6],
    pub version: Vec<u8>,
    pub timestamp: Option<Instant>,
}

impl HandSnapshot {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn update_timestamp(&mut self) {
        self.timestamp = Some(Instant::now());
    }

    pub fn merge_from(&mut self, other: &HandSnapshot) {
        for i in 0..6 {
            if other.positions[i].is_some() {
                self.positions[i] = other.positions[i];
            }
            if other.speeds[i].is_some() {
                self.speeds[i] = other.speeds[i];
            }
            if other.torques[i].is_some() {
                self.torques[i] = other.torques[i];
            }
            if other.temperatures[i].is_some() {
                self.temperatures[i] = other.temperatures[i];
            }
            if other.faults[i] != 0 {
                self.faults[i] = other.faults[i];
            }
        }
        if !other.version.is_empty() {
            self.version = other.version.clone();
        }
        if other.timestamp.is_some() {
            self.timestamp = other.timestamp;
        }
    }

    pub fn clone_snapshot(&self) -> Self {
        self.clone()
    }
}

/// 灵巧手状态（单个手指）
#[derive(Debug, Clone)]
pub struct HandStatus {
    pub timestamp: Instant,
    pub grip: f32,
}

/// 灵巧手完整状态（6 个手指）
#[derive(Debug, Clone)]
pub struct HandFullStatus {
    pub timestamp: Instant,
    pub positions: [f32; 6],
    pub speeds: [f32; 6],
    pub torques: [f32; 6],
    pub temperatures: [f32; 6],
    pub faults: [u8; 6],
}

/// 生命周期接口
pub trait Lifecycle {
    fn initialize(&self) -> Result<()>;
    fn start(&self) -> Result<()>;
    fn close(&self) -> Result<()>;
    fn shutdown(&self) -> Result<()>;
}

/// 电机驱动接口（eu/dm）
pub trait MotorDriver: Lifecycle + Send + Sync {
    fn set_mode(&self, node_id: u8, mode: ControlMode) -> Result<()>;
    fn command_position(&self, node_id: u8, position: f32, velocity: f32) -> Result<()>;
    fn command_velocity(&self, node_id: u8, velocity: f32) -> Result<()>;
    fn command_torque(&self, node_id: u8, torque: f32) -> Result<()>;
    fn get_status(&self, node_id: u8) -> Result<MotorStatus>;
}

/// 灵巧手驱动接口（O6）
pub trait HandDriver: Lifecycle + Send + Sync {
    /// 设定夹持开度（0~1）
    fn set_grip(&self, node_id: u8, value: f32) -> Result<()>;
    fn get_status(&self, node_id: u8) -> Result<HandStatus>;

    /// 设置所有手指位置（0~255）
    fn set_positions(&self, positions: &[u8; 6]) -> Result<()>;
    /// 设置所有手指速度（0~255）
    fn set_speeds(&self, speeds: &[u8; 6]) -> Result<()>;
    /// 设置所有手指力矩（0~255）
    fn set_torques(&self, torques: &[u8; 6]) -> Result<()>;
    /// 获取完整状态快照
    fn get_snapshot(&self) -> Result<HandSnapshot>;
    /// 获取完整状态
    fn get_full_status(&self) -> Result<HandFullStatus>;
}
