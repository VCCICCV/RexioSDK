use crate::motor::config::MotorDriverConfig;
use crate::motor::types::{ControlMode, Lifecycle, MotorDriver, MotorStatus};
use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use serde::Deserialize;
use socketcan::frame::CanDataFrame;
use socketcan::{CanFrame, CanSocket, EmbeddedFrame, Frame, StandardId, Socket};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tracing::{debug, error, info, warn};

// ============================================================================
// DM 电机控制命令常量
// ============================================================================
const DM_ENABLE: u8 = 0xFC;
const DM_DISABLE: u8 = 0xFD;
const DM_SAVE_ZERO_POS: u8 = 0xFE;
const DM_CLEAR_ERROR: u8 = 0xFB;

// 控制模式 ID 偏移
const MIT_MODE_ID_OFFSET: u16 = 0x000;
const POS_MODE_ID_OFFSET: u16 = 0x100;
const VEL_MODE_ID_OFFSET: u16 = 0x200;
const TOR_POS_MODE_ID_OFFSET: u16 = 0x300;

/// DM 电机控制模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DmControlMode {
    Mit = 1,
    Position = 2,
    Velocity = 3,
    TorquePosition = 4,
}

impl DmControlMode {
    pub fn id_offset(&self) -> u16 {
        match self {
            DmControlMode::Mit => MIT_MODE_ID_OFFSET,
            DmControlMode::Position => POS_MODE_ID_OFFSET,
            DmControlMode::Velocity => VEL_MODE_ID_OFFSET,
            DmControlMode::TorquePosition => TOR_POS_MODE_ID_OFFSET,
        }
    }

    pub fn from_control_mode(mode: ControlMode) -> Self {
        match mode {
            ControlMode::Position => DmControlMode::Position,
            ControlMode::Velocity => DmControlMode::Velocity,
            ControlMode::Torque => DmControlMode::TorquePosition,
            ControlMode::Idle => DmControlMode::Mit,
        }
    }
}

// ============================================================================
// 电机类型参数表（参考 Python dm_can.py）
// ============================================================================
#[derive(Debug, Clone)]
pub struct MotorTypeParams {
    pub p_max: f32,
    pub v_max: f32,
    pub t_max: f32,
    pub kp_min: f32,
    pub kp_max: f32,
    pub kd_min: f32,
    pub kd_max: f32,
}

impl Default for MotorTypeParams {
    fn default() -> Self {
        Self {
            p_max: 12.5,
            v_max: 45.0,
            t_max: 20.0,
            kp_min: 0.0,
            kp_max: 500.0,
            kd_min: 0.0,
            kd_max: 5.0,
        }
    }
}

/// 获取电机类型参数（参考 Python motor_type_params）
pub fn get_motor_type_params(motor_type: u8) -> MotorTypeParams {
    let default = MotorTypeParams::default();
    match motor_type {
        0 => MotorTypeParams { p_max: 12.5, v_max: 30.0, t_max: 10.0, ..default },   // DM4310
        1 => MotorTypeParams { p_max: 12.5, v_max: 50.0, t_max: 10.0, ..default },   // DM4310_48V
        2 => MotorTypeParams { p_max: 12.5, v_max: 8.0, t_max: 28.0, ..default },    // DM4340
        3 => MotorTypeParams { p_max: 12.5, v_max: 10.0, t_max: 28.0, ..default },   // DM4340_48V
        4 => MotorTypeParams { p_max: 12.5, v_max: 45.0, t_max: 20.0, ..default },   // DM6006
        5 => MotorTypeParams { p_max: 12.5, v_max: 45.0, t_max: 40.0, ..default },   // DM8006
        6 => MotorTypeParams { p_max: 12.5, v_max: 45.0, t_max: 54.0, ..default },   // DM8009
        7 => MotorTypeParams { p_max: 12.5, v_max: 25.0, t_max: 200.0, ..default },  // DM10010L
        8 => MotorTypeParams { p_max: 12.5, v_max: 20.0, t_max: 200.0, ..default },  // DM10010
        9 => MotorTypeParams { p_max: 12.5, v_max: 280.0, t_max: 1.0, ..default },   // DMH3510
        10 => MotorTypeParams { p_max: 12.5, v_max: 45.0, t_max: 10.0, ..default },  // DMG6215
        11 => MotorTypeParams { p_max: 12.5, v_max: 45.0, t_max: 10.0, ..default },  // DMH6220
        12 => MotorTypeParams { p_max: 12.5, v_max: 10.0, t_max: 12.0, ..default },  // DMJH11
        _ => default,
    }
}

// ============================================================================
// 反馈数据结构
// ============================================================================
#[derive(Debug, Clone, Default)]
pub struct DmFeedback {
    pub motor_id: u8,
    pub error_status: u8,
    pub position: f32,      // 度
    pub velocity: f32,      // 度/秒
    pub torque: f32,        // Nm
    pub temperature_mos: u8,
    pub temperature_rotor: u8,
    pub timestamp: Option<Instant>,
}

// ============================================================================
// 配置结构
// ============================================================================
#[derive(Debug, Clone, Deserialize)]
struct DmSettings {
    bus: String,
    #[serde(default)]
    limits: Option<LimitParams>,
    #[serde(default = "default_cmd_interval_us")]
    cmd_interval_us: u64,
}

fn default_cmd_interval_us() -> u64 {
    200
}

#[derive(Debug, Clone, Deserialize, Default)]
struct LimitParams {
    #[serde(default = "default_p_max")]
    p_max: f32,
    #[serde(default = "default_v_max")]
    v_max: f32,
    #[serde(default = "default_t_max")]
    t_max: f32,
    #[serde(default = "default_kp_max")]
    kp_max: f32,
    #[serde(default = "default_kd_max")]
    kd_max: f32,
}

fn default_p_max() -> f32 { 12.5 }
fn default_v_max() -> f32 { 45.0 }
fn default_t_max() -> f32 { 20.0 }
fn default_kp_max() -> f32 { 500.0 }
fn default_kd_max() -> f32 { 5.0 }

// ============================================================================
// DM 电机驱动
// ============================================================================
pub struct DmMotorDriver {
    settings: DmSettings,
    socket: Mutex<CanSocket>,
    /// 每个电机的控制模式
    control_modes: Mutex<HashMap<u8, DmControlMode>>,
    /// 每个电机的类型
    motor_types: Mutex<HashMap<u8, u8>>,
    /// 每个电机的参数限制
    motor_params: Mutex<HashMap<u8, MotorTypeParams>>,
    /// 反馈缓存
    feedback_cache: Mutex<HashMap<u8, DmFeedback>>,
    /// 状态缓存
    status_cache: Mutex<HashMap<u8, MotorStatus>>,
    /// 默认限制参数
    default_limits: MotorTypeParams,
    /// 命令间隔
    cmd_interval: Duration,
    running: AtomicBool,
    stop_flag: Arc<AtomicBool>,
    /// 接收线程句柄
    recv_thread: Mutex<Option<thread::JoinHandle<()>>>,
}

impl DmMotorDriver {
    pub fn new(cfg: &MotorDriverConfig) -> Result<Self> {
        let settings: DmSettings = cfg
            .settings
            .clone()
            .try_into()
            .map_err(|e| anyhow!("DM 电机配置错误: {e}"))?;

        let socket = CanSocket::open(&settings.bus)?;

        let default_limits = if let Some(ref lim) = settings.limits {
            MotorTypeParams {
                p_max: lim.p_max,
                v_max: lim.v_max,
                t_max: lim.t_max,
                kp_min: 0.0,
                kp_max: lim.kp_max,
                kd_min: 0.0,
                kd_max: lim.kd_max,
            }
        } else {
            MotorTypeParams::default()
        };

        Ok(Self {
            settings: settings.clone(),
            socket: Mutex::new(socket),
            control_modes: Mutex::new(HashMap::new()),
            motor_types: Mutex::new(HashMap::new()),
            motor_params: Mutex::new(HashMap::new()),
            feedback_cache: Mutex::new(HashMap::new()),
            status_cache: Mutex::new(HashMap::new()),
            default_limits,
            cmd_interval: Duration::from_micros(settings.cmd_interval_us),
            running: AtomicBool::new(false),
            stop_flag: Arc::new(AtomicBool::new(false)),
            recv_thread: Mutex::new(None),
        })
    }

    /// 注册电机
    pub fn register_motor(&self, node_id: u8, motor_type: u8, mode: DmControlMode) {
        self.motor_types.lock().insert(node_id, motor_type);
        self.motor_params.lock().insert(node_id, get_motor_type_params(motor_type));
        self.control_modes.lock().insert(node_id, mode);
    }

    /// 获取电机参数
    fn get_params(&self, node_id: u8) -> MotorTypeParams {
        self.motor_params
            .lock()
            .get(&node_id)
            .cloned()
            .unwrap_or_else(|| self.default_limits.clone())
    }

    /// 获取控制模式
    fn get_dm_mode(&self, node_id: u8) -> DmControlMode {
        *self.control_modes.lock().get(&node_id).unwrap_or(&DmControlMode::Mit)
    }

    fn ensure_running(&self) -> Result<()> {
        if self.running.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(anyhow!("电机未启动"))
        }
    }

    // ========================================================================
    // 编解码函数
    // ========================================================================
    fn float_to_uint(x: f32, x_min: f32, x_max: f32, bits: u32) -> u32 {
        let span = (x_max - x_min) as f64;
        let offset = x_min as f64;
        let value = ((x as f64 - offset) * ((1u64 << bits) as f64 - 1.0) / span).round();
        value.clamp(0.0, ((1u64 << bits) - 1) as f64) as u32
    }

    fn uint_to_float(x: u32, x_min: f32, x_max: f32, bits: u32) -> f32 {
        let span = (x_max - x_min) as f64;
        let data_norm = x as f64 / ((1u64 << bits) - 1) as f64;
        (data_norm * span + x_min as f64) as f32
    }

    /// 解析反馈帧
    fn parse_feedback(&self, node_id: u8, data: &[u8]) -> Option<DmFeedback> {
        if data.len() < 8 {
            return None;
        }

        let params = self.get_params(node_id);

        let rec_motor_id = data[0] & 0x0F;
        let error_status = data[0] >> 4;
        let pos_uint = ((data[1] as u32) << 8) | (data[2] as u32);
        let vel_uint = ((data[3] as u32) << 4) | ((data[4] as u32) >> 4);
        let tor_uint = (((data[4] & 0x0F) as u32) << 8) | (data[5] as u32);

        let pos_rad = Self::uint_to_float(pos_uint, -params.p_max, params.p_max, 16);
        let vel_rad = Self::uint_to_float(vel_uint, -params.v_max, params.v_max, 12);
        let torque = Self::uint_to_float(tor_uint, -params.t_max, params.t_max, 12);

        Some(DmFeedback {
            motor_id: rec_motor_id,
            error_status,
            position: pos_rad.to_degrees(),
            velocity: vel_rad.to_degrees(),
            torque,
            temperature_mos: data[6],
            temperature_rotor: data[7],
            timestamp: Some(Instant::now()),
        })
    }

    // ========================================================================
    // CAN 发送函数
    // ========================================================================
    fn send_frame(&self, can_id: u16, data: &[u8]) -> Result<()> {
        let id = StandardId::new(can_id).ok_or_else(|| anyhow!("无效 CAN ID: {}", can_id))?;
        let frame = CanDataFrame::new(id, data).ok_or_else(|| anyhow!("CAN frame 构造失败"))?;
        self.socket.lock().write_frame(&frame)?;
        thread::sleep(self.cmd_interval);
        Ok(())
    }

    /// 发送简单命令（使能/失能/清错/保存零点）
    fn send_simple_cmd(&self, node_id: u8, command: u8) -> Result<()> {
        let data = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, command];
        let mode = self.get_dm_mode(node_id);

        // 对所有模式偏移发送命令以确保送达
        for offset in [MIT_MODE_ID_OFFSET, POS_MODE_ID_OFFSET, VEL_MODE_ID_OFFSET, TOR_POS_MODE_ID_OFFSET] {
            let can_id = node_id as u16 + offset;
            if let Err(e) = self.send_frame(can_id, &data) {
                warn!("发送命令 0x{:02X} 到电机 {} 偏移 0x{:03X} 失败: {}", command, node_id, offset, e);
            }
        }
        Ok(())
    }

    /// MIT 模式控制
    pub fn send_mit_control(
        &self,
        node_id: u8,
        position_deg: f32,
        velocity_deg: f32,
        kp: f32,
        kd: f32,
        torque: f32,
    ) -> Result<()> {
        let params = self.get_params(node_id);

        let pos_rad = position_deg.to_radians();
        let vel_rad = velocity_deg.to_radians();

        let p = Self::float_to_uint(pos_rad, -params.p_max, params.p_max, 16);
        let v = Self::float_to_uint(vel_rad, -params.v_max, params.v_max, 12);
        let kp_u = Self::float_to_uint(kp, params.kp_min, params.kp_max, 12);
        let kd_u = Self::float_to_uint(kd, params.kd_min, params.kd_max, 12);
        let t = Self::float_to_uint(torque, -params.t_max, params.t_max, 12);

        let data = [
            (p >> 8) as u8,
            p as u8,
            (v >> 4) as u8,
            ((v & 0x0F) << 4) as u8 | ((kp_u >> 8) & 0x0F) as u8,
            kp_u as u8,
            (kd_u >> 4) as u8,
            ((kd_u & 0x0F) << 4) as u8 | ((t >> 8) & 0x0F) as u8,
            t as u8,
        ];

        let can_id = node_id as u16 + MIT_MODE_ID_OFFSET;
        self.send_frame(can_id, &data)
    }

    /// 经典位置控制（POS 模式）
    pub fn send_position_control(&self, node_id: u8, position_deg: f32, max_speed_deg: f32) -> Result<()> {
        let pos_rad = position_deg.to_radians();
        let vel_rad = max_speed_deg.to_radians();

        let pos_bytes = pos_rad.to_le_bytes();
        let vel_bytes = vel_rad.to_le_bytes();

        let mut data = [0u8; 8];
        data[0..4].copy_from_slice(&pos_bytes);
        data[4..8].copy_from_slice(&vel_bytes);

        let can_id = node_id as u16 + POS_MODE_ID_OFFSET;
        self.send_frame(can_id, &data)
    }

    /// 经典速度控制（VEL 模式）
    pub fn send_velocity_control(&self, node_id: u8, velocity_deg: f32) -> Result<()> {
        let vel_rad = velocity_deg.to_radians();
        let vel_bytes = vel_rad.to_le_bytes();

        let mut data = [0u8; 8];
        data[0..4].copy_from_slice(&vel_bytes);

        let can_id = node_id as u16 + VEL_MODE_ID_OFFSET;
        self.send_frame(can_id, &data)
    }

    /// 力矩位置控制（TOR_POS 模式）
    pub fn send_torque_position_control(
        &self,
        node_id: u8,
        torque: f32,
        position_deg: Option<f32>,
        velocity_deg: Option<f32>,
    ) -> Result<()> {
        let params = self.get_params(node_id);

        // 如果未提供位置，使用当前位置
        let position = position_deg.unwrap_or_else(|| {
            self.feedback_cache.lock().get(&node_id).map(|f| f.position).unwrap_or(0.0)
        });
        let velocity = velocity_deg.unwrap_or(0.0);

        let pos_rad = position.to_radians();
        let pos_bytes = pos_rad.to_le_bytes();

        let vel_scaled = (velocity.to_radians() * 100.0) as i16;
        let vel_uint = vel_scaled as u16;

        let torque_ratio = if params.t_max > 0.0 {
            (torque / params.t_max).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let torque_counts = (torque_ratio * 10000.0) as i16;
        let torque_uint = torque_counts as u16;

        let mut data = [0u8; 8];
        data[0..4].copy_from_slice(&pos_bytes);
        data[4] = (vel_uint & 0xFF) as u8;
        data[5] = ((vel_uint >> 8) & 0xFF) as u8;
        data[6] = (torque_uint & 0xFF) as u8;
        data[7] = ((torque_uint >> 8) & 0xFF) as u8;

        let can_id = node_id as u16 + TOR_POS_MODE_ID_OFFSET;
        self.send_frame(can_id, &data)
    }

    /// 使能电机
    pub fn enable_motor(&self, node_id: u8) -> Result<()> {
        // 先失能、清错，再使能
        self.send_simple_cmd(node_id, DM_DISABLE)?;
        self.send_simple_cmd(node_id, DM_CLEAR_ERROR)?;

        let mode = self.get_dm_mode(node_id);
        let data = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, DM_ENABLE];

        // 发送多次确保使能
        for _ in 0..3 {
            let can_id = node_id as u16 + mode.id_offset();
            self.send_frame(can_id, &data)?;
        }
        Ok(())
    }

    /// 失能电机
    pub fn disable_motor(&self, node_id: u8) -> Result<()> {
        self.send_simple_cmd(node_id, DM_DISABLE)
    }

    /// 清除错误
    pub fn clear_error(&self, node_id: u8) -> Result<()> {
        self.send_simple_cmd(node_id, DM_CLEAR_ERROR)
    }

    /// 保存零点
    pub fn save_zero_position(&self, node_id: u8) -> Result<()> {
        self.send_simple_cmd(node_id, DM_SAVE_ZERO_POS)
    }

    /// 切换控制模式
    pub fn change_control_mode(&self, node_id: u8, mode: DmControlMode) -> Result<()> {
        self.control_modes.lock().insert(node_id, mode);
        info!("电机 {} 控制模式切换到: {:?}", node_id, mode);
        Ok(())
    }

    /// 获取反馈数据
    pub fn get_feedback(&self, node_id: u8) -> Option<DmFeedback> {
        self.feedback_cache.lock().get(&node_id).cloned()
    }

    /// 获取错误状态
    pub fn get_error_state(&self, node_id: u8) -> Option<u8> {
        self.feedback_cache.lock().get(&node_id).map(|f| f.error_status)
    }

    /// 获取温度（MOS 和转子平均值）
    pub fn get_temperature(&self, node_id: u8) -> Option<f32> {
        self.feedback_cache.lock().get(&node_id).map(|f| {
            (f.temperature_mos as f32 + f.temperature_rotor as f32) / 2.0
        })
    }

    fn update_status_from_feedback(&self, node_id: u8, feedback: &DmFeedback) {
        let mode = match self.get_dm_mode(node_id) {
            DmControlMode::Mit => ControlMode::Idle,
            DmControlMode::Position => ControlMode::Position,
            DmControlMode::Velocity => ControlMode::Velocity,
            DmControlMode::TorquePosition => ControlMode::Torque,
        };

        let status = MotorStatus {
            timestamp: feedback.timestamp.unwrap_or_else(Instant::now),
            position: feedback.position,
            velocity: feedback.velocity,
            torque: feedback.torque,
            mode,
            node_id,
        };
        self.status_cache.lock().insert(node_id, status);
    }
}

impl Lifecycle for DmMotorDriver {
    fn initialize(&self) -> Result<()> {
        info!("DM 电机初始化 bus={}", self.settings.bus);
        Ok(())
    }

    fn start(&self) -> Result<()> {
        self.running.store(true, Ordering::SeqCst);
        self.stop_flag.store(false, Ordering::SeqCst);
        debug!("DM 电机上线");
        Ok(())
    }

    fn close(&self) -> Result<()> {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);

        // 等待接收线程结束
        if let Some(handle) = self.recv_thread.lock().take() {
            let _ = handle.join();
        }
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        // 失能所有已注册的电机
        let motor_ids: Vec<u8> = self.motor_types.lock().keys().cloned().collect();
        for node_id in motor_ids {
            if let Err(e) = self.disable_motor(node_id) {
                warn!("关闭时失能电机 {} 失败: {}", node_id, e);
            }
        }
        self.close()
    }
}

impl MotorDriver for DmMotorDriver {
    fn set_mode(&self, node_id: u8, mode: ControlMode) -> Result<()> {
        self.ensure_running()?;
        let dm_mode = DmControlMode::from_control_mode(mode);
        self.change_control_mode(node_id, dm_mode)
    }

    fn command_position(&self, node_id: u8, position: f32, velocity: f32) -> Result<()> {
        self.ensure_running()?;
        let mode = self.get_dm_mode(node_id);

        match mode {
            DmControlMode::Position => {
                self.send_position_control(node_id, position, velocity)
            }
            _ => {
                // 用 MIT 模式模拟位置控制
                let params = self.get_params(node_id);
                let kp = params.kp_max * 0.5;
                let kd = params.kd_max * 0.5;
                self.send_mit_control(node_id, position, velocity, kp, kd, 0.0)
            }
        }
    }

    fn command_velocity(&self, node_id: u8, velocity: f32) -> Result<()> {
        self.ensure_running()?;
        let mode = self.get_dm_mode(node_id);

        match mode {
            DmControlMode::Velocity => {
                self.send_velocity_control(node_id, velocity)
            }
            _ => {
                // 用 MIT 模式模拟速度控制：KP=0 取消位置环
                let params = self.get_params(node_id);
                let kd = params.kd_max * 0.2;
                self.send_mit_control(node_id, 0.0, velocity, 0.0, kd, 0.2)
            }
        }
    }

    fn command_torque(&self, node_id: u8, torque: f32) -> Result<()> {
        self.ensure_running()?;
        let mode = self.get_dm_mode(node_id);

        match mode {
            DmControlMode::TorquePosition => {
                self.send_torque_position_control(node_id, torque, None, None)
            }
            _ => {
                // 用 MIT 模式纯力矩控制：KP/KD=0
                self.send_mit_control(node_id, 0.0, 0.0, 0.0, 0.0, torque)
            }
        }
    }

    fn get_status(&self, node_id: u8) -> Result<MotorStatus> {
        if !self.running.load(Ordering::SeqCst) {
            warn!("读取状态时电机未启动");
        }

        // 发送零命令触发反馈
        let _ = self.send_mit_control(node_id, 0.0, 0.0, 0.0, 0.0, 0.0);

        if let Some(status) = self.status_cache.lock().get(&node_id).cloned() {
            return Ok(status);
        }

        // 返回默认状态
        let mode = match self.get_dm_mode(node_id) {
            DmControlMode::Mit => ControlMode::Idle,
            DmControlMode::Position => ControlMode::Position,
            DmControlMode::Velocity => ControlMode::Velocity,
            DmControlMode::TorquePosition => ControlMode::Torque,
        };

        Ok(MotorStatus {
            timestamp: Instant::now(),
            position: 0.0,
            velocity: 0.0,
            torque: 0.0,
            mode,
            node_id,
        })
    }
}
