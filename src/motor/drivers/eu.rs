use crate::motor::config::MotorDriverConfig;
use crate::motor::types::{ControlMode, Lifecycle, MotorDriver, MotorStatus};
use anyhow::{anyhow, Result};
use socketcan::frame::CanDataFrame;
use socketcan::{CanSocket, EmbeddedFrame, StandardId, Socket};
use parking_lot::Mutex;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tracing::{debug, info, warn};

/// CiA402 SDO 索引常量
mod cia402 {
    pub const MODE_OF_OPERATION: u16 = 0x6060;
    pub const CONTROL_WORD: u16 = 0x6040;
    pub const STATUS_WORD: u16 = 0x6041;
    pub const ACCELERATION: u16 = 0x6083;
    pub const DECELERATION: u16 = 0x6084;
    pub const PROFILE_VELOCITY: u16 = 0x6081;
    pub const ACTUAL_SPEED: u16 = 0x606C;
    pub const TARGET_POSITION: u16 = 0x607A;
    pub const ACTUAL_POSITION: u16 = 0x6064;
    pub const TARGET_VELOCITY: u16 = 0x60FF;
    pub const TARGET_TORQUE: u16 = 0x6071;
    pub const ACTUAL_TORQUE: u16 = 0x6077;
    pub const TORQUE_SLOPE: u16 = 0x6087;
    pub const SERVO_TEMPERATURE: u16 = 0x2016;
    pub const SAVE_PARA: u16 = 0x1010;
    pub const HOME_OFFSET: u16 = 0x607C;
    pub const SOFTWARE_LIMIT: u16 = 0x607D;
    pub const ERROR_CODE: u16 = 0x603F;
    pub const HOMING_METHOD: u16 = 0x6098;
}

/// CiA402 操作模式值
mod mode_value {
    pub const PROFILE_POSITION: u8 = 1;
    pub const PROFILE_VELOCITY: u8 = 3;
    pub const PROFILE_TORQUE: u8 = 4;
    pub const HOMING: u8 = 6;
    pub const INTERPOLATED_POSITION: u8 = 7;
    pub const CSP: u8 = 8;  // Cyclic Synchronous Position
    pub const CSV: u8 = 9;  // Cyclic Synchronous Velocity
    pub const CST: u8 = 10; // Cyclic Synchronous Torque
}

/// 每圈脉冲数（编码器分辨率）
const SHAFT_REVOLUTION: i32 = 7_929_856;

/// Homing 方法：当前位置作为零位
const HOMING_METHOD_CURRENT_POSITION: u8 = 35;

#[derive(Debug, Clone, Deserialize)]
struct EuSettings {
    /// socketcan 设备，如 can0
    bus: String,
    /// CiA402 心跳/SDO 超时（毫秒）
    #[serde(default = "default_timeout_ms")]
    timeout_ms: u64,
    /// 减速比（默认 1.0）
    #[serde(default = "default_reduction")]
    reduction: f32,
}

fn default_timeout_ms() -> u64 {
    100
}

fn default_reduction() -> f32 {
    1.0
}

/// 节点上下文，缓存单个关节的运行态参数
#[derive(Debug)]
struct NodeContext {
    node_id: u8,
    reduction: f32,
    zero_offset_counts: i32,
    enabled: bool,
    mode: ControlMode,
    mode_value: u8,
    /// 软件限位（度）
    limit_lower_deg: Option<f32>,
    limit_upper_deg: Option<f32>,
}

/// 欧姆龙/欧系电机驱动，封装 CiA402 SDO/状态映射。
pub struct EuMotorDriver {
    settings: EuSettings,
    socket: CanSocket,
    /// 节点上下文映射（node_id -> context）
    contexts: Mutex<HashMap<u8, NodeContext>>,
    /// 全局状态缓存
    position: Mutex<f32>,
    velocity: Mutex<f32>,
    torque: Mutex<f32>,
    running: AtomicBool,
}

impl EuMotorDriver {
    pub fn new(cfg: &MotorDriverConfig) -> Result<Self> {
        let settings: EuSettings = cfg
            .settings
            .clone()
            .try_into()
            .map_err(|e| anyhow!("EU 电机配置错误: {e}"))?;
        let socket = CanSocket::open(&settings.bus)?;
        Ok(Self {
            settings,
            socket,
            mode: Mutex::new(ControlMode::Idle),
            position: Mutex::new(0.0),
            velocity: Mutex::new(0.0),
            torque: Mutex::new(0.0),
            running: AtomicBool::new(false),
        })
    }

    fn sdo_write_u32(&self, node_id: u8, index: u16, sub: u8, val: u32, len: u8) -> Result<()> {
        let cs = match len {
            1 => 0x2F,
            2 => 0x2B,
            3 => 0x27,
            4 => 0x23,
            _ => return Err(anyhow!("不支持的写入长度 {len}")),
        };
        let cob_id = 0x600 + node_id as u16;
        let mut data = [0u8; 8];
        data[0] = cs;
        data[1] = (index & 0xFF) as u8;
        data[2] = (index >> 8) as u8;
        data[3] = sub;
        data[4..8].copy_from_slice(&val.to_le_bytes());
        let id = StandardId::new(cob_id).ok_or_else(|| anyhow!("无效 CAN ID"))?;
        let frame = CanDataFrame::new(id, &data).ok_or_else(|| anyhow!("CAN frame 构造失败"))?;
        self.socket.write_frame(&frame)?;
        Ok(())
    }

    fn enable_operation(&self, node_id: u8, mode_val: u8) -> Result<()> {
        // 切换模式
        self.sdo_write_u32(node_id, 0x6060, 0x00, mode_val as u32, 1)?;
        // CiA402 状态机：shutdown -> switch on -> enable
        self.sdo_write_u32(node_id, 0x6040, 0x00, 0x0006, 2)?;
        self.sdo_write_u32(node_id, 0x6040, 0x00, 0x0007, 2)?;
        self.sdo_write_u32(node_id, 0x6040, 0x00, 0x000F, 2)?;
        Ok(())
    }

    fn ensure_running(&self) -> Result<()> {
        if self.running.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(anyhow!("电机未启动"))
        }
    }
}

impl Lifecycle for EuMotorDriver {
    fn initialize(&self) -> Result<()> {
        info!("EU 电机初始化 bus={}", self.settings.bus);
        Ok(())
    }

    fn start(&self) -> Result<()> {
        self.running.store(true, Ordering::SeqCst);
        debug!("EU 电机上线");
        Ok(())
    }

    fn close(&self) -> Result<()> {
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        self.close()
    }
}

impl MotorDriver for EuMotorDriver {
    fn set_mode(&self, node_id: u8, mode: ControlMode) -> Result<()> {
        self.ensure_running()?;
        let mode_val = match mode {
            ControlMode::Position => 1,
            ControlMode::Velocity => 3,
            ControlMode::Torque => 4,
            ControlMode::Idle => 1,
        };
        self.enable_operation(node_id, mode_val)?;
        *self.mode.lock() = mode;
        Ok(())
    }

    fn command_position(&self, node_id: u8, position: f32, velocity: f32) -> Result<()> {
        self.ensure_running()?;
        // 转换：假设编码器 1000 counts/rad
        let pos_counts = (position * 1000.0) as i32 as u32;
        let vel_counts = (velocity * 1000.0) as i32 as u32;
        self.sdo_write_u32(node_id, 0x6081, 0x00, vel_counts, 4)?; // profile velocity
        self.sdo_write_u32(node_id, 0x607A, 0x00, pos_counts, 4)?; // target position
        self.sdo_write_u32(node_id, 0x6040, 0x00, 0x003F, 2)?;
        *self.position.lock() = position;
        *self.velocity.lock() = velocity;
        Ok(())
    }

    fn command_velocity(&self, node_id: u8, velocity: f32) -> Result<()> {
        self.ensure_running()?;
        let vel_counts = (velocity * 1000.0) as i32 as u32;
        self.sdo_write_u32(node_id, 0x60FF, 0x00, vel_counts, 4)?;
        self.sdo_write_u32(node_id, 0x6040, 0x00, 0x000F, 2)?;
        *self.velocity.lock() = velocity;
        Ok(())
    }

    fn command_torque(&self, node_id: u8, torque: f32) -> Result<()> {
        self.ensure_running()?;
        let tq_counts = (torque * 1000.0) as i32 as u32;
        self.sdo_write_u32(node_id, 0x6071, 0x00, tq_counts, 2)?;
        self.sdo_write_u32(node_id, 0x6040, 0x00, 0x000F, 2)?;
        *self.torque.lock() = torque;
        Ok(())
    }

    fn get_status(&self, node_id: u8) -> Result<MotorStatus> {
        if !self.running.load(Ordering::SeqCst) {
            warn!("读取状态时电机未启动");
        }
        Ok(MotorStatus {
            timestamp: Instant::now(),
            position: *self.position.lock(),
            velocity: *self.velocity.lock(),
            torque: *self.torque.lock(),
            mode: *self.mode.lock(),
            node_id,
        })
    }
}
