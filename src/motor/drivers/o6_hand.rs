use crate::motor::config::MotorDriverConfig;
use crate::motor::types::{HandDriver, HandFullStatus, HandSnapshot, HandStatus, Lifecycle};
use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use serde::Deserialize;
use socketcan::frame::CanDataFrame;
use socketcan::{CanSocket, EmbeddedFrame, StandardId, Socket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

/// 帧类型常量（参考 Python o6_can.py）
mod frame_type {
    pub const POSITION: u8 = 0x01;
    pub const TORQUE: u8 = 0x02;
    pub const SPEED: u8 = 0x05;
    pub const TEMPERATURE: u8 = 0x33;
    pub const FAULT: u8 = 0x35;
    pub const VERSION: u8 = 0x64;
}

#[derive(Debug, Clone, Deserialize)]
struct O6Settings {
    /// CAN 总线设备名，如 can0
    bus: Option<String>,
    /// CAN ID（左手默认 0x28，右手默认 0x27）
    id: Option<u8>,
    /// 轮询间隔（秒）
    #[serde(default = "default_poll_interval")]
    poll_interval: f32,
    /// 手的方向（left/right）
    #[serde(default)]
    handedness: Option<String>,
}

fn default_poll_interval() -> f32 {
    0.05
}

/// O6 灵巧手驱动，支持 CAN 通信。
pub struct O6HandDriver {
    settings: O6Settings,
    can_id: u8,
    /// CAN socket（使用 Mutex 支持内部可变性）
    socket: Mutex<Option<CanSocket>>,
    grip: Mutex<f32>,
    /// 命令缓存
    command_positions: Mutex<[u8; 6]>,
    command_speeds: Mutex<[u8; 6]>,
    command_torques: Mutex<[u8; 6]>,
    /// 状态快照
    snapshot: Mutex<HandSnapshot>,
    running: AtomicBool,
}

impl O6HandDriver {
    pub fn new(cfg: &MotorDriverConfig) -> Result<Self> {
        let settings: O6Settings = cfg
            .settings
            .clone()
            .try_into()
            .map_err(|e| anyhow!("O6 手配置错误: {e}"))?;

        // 根据 handedness 确定默认 CAN ID
        let default_id = match settings.handedness.as_deref() {
            Some("left") => 0x28,
            _ => 0x27, // 默认右手
        };
        let can_id = settings.id.unwrap_or(default_id);

        Ok(Self {
            settings,
            can_id,
            socket: Mutex::new(None),
            grip: Mutex::new(0.0),
            command_positions: Mutex::new([0u8; 6]),
            command_speeds: Mutex::new([200u8; 6]), // 默认速度
            command_torques: Mutex::new([180u8; 6]), // 默认力矩
            snapshot: Mutex::new(HandSnapshot::empty()),
            running: AtomicBool::new(false),
        })
    }

    fn ensure_running(&self) -> Result<()> {
        if self.running.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(anyhow!("手未启动"))
        }
    }

    /// 发送 CAN 帧
    fn send_frame(&self, frame_type: u8, payload: &[u8]) -> Result<()> {
        let socket_guard = self.socket.lock();
        let socket = socket_guard.as_ref().ok_or_else(|| anyhow!("CAN 总线未初始化"))?;

        let mut data = vec![frame_type];
        data.extend_from_slice(payload);

        let id = StandardId::new(self.can_id as u16).ok_or_else(|| anyhow!("无效 CAN ID"))?;
        let frame = CanDataFrame::new(id, &data).ok_or_else(|| anyhow!("CAN frame 构造失败"))?;
        socket.write_frame(&frame)?;
        Ok(())
    }

    /// 更新快照中的数组字段
    fn update_snapshot_array(&self, field: &str, values: &[u8]) {
        let mut snap = self.snapshot.lock();
        let vals: Vec<Option<f32>> = values.iter().take(6).map(|&v| Some(v as f32)).collect();

        match field {
            "positions" => {
                for (i, v) in vals.iter().enumerate() {
                    snap.positions[i] = *v;
                }
            }
            "speeds" => {
                for (i, v) in vals.iter().enumerate() {
                    snap.speeds[i] = *v;
                }
            }
            "torques" => {
                for (i, v) in vals.iter().enumerate() {
                    snap.torques[i] = *v;
                }
            }
            "temperatures" => {
                for (i, v) in vals.iter().enumerate() {
                    snap.temperatures[i] = *v;
                }
            }
            _ => {}
        }
        snap.update_timestamp();
    }
}

impl Lifecycle for O6HandDriver {
    fn initialize(&self) -> Result<()> {
        let bus = self.settings.bus.as_deref().unwrap_or("can0");
        info!("O6 手初始化 bus={} id=0x{:02X}", bus, self.can_id);

        // 打开 CAN socket
        let can_socket = CanSocket::open(bus)
            .map_err(|e| anyhow!("打开 CAN 总线 {} 失败: {}", bus, e))?;

        *self.socket.lock() = Some(can_socket);
        info!("O6 手 CAN 总线已打开: {}", bus);
        Ok(())
    }

    fn start(&self) -> Result<()> {
        let bus = self.settings.bus.as_deref().unwrap_or("can0");

        // 确保 socket 已初始化
        if self.socket.lock().is_none() {
            self.initialize()?;
        }

        info!("O6 手启动 bus={} id=0x{:02X}", bus, self.can_id);

        self.running.store(true, Ordering::SeqCst);

        // 发送默认速度和力矩
        let speeds = *self.command_speeds.lock();
        let torques = *self.command_torques.lock();

        if let Err(e) = self.send_frame(frame_type::SPEED, &speeds) {
            warn!("发送默认速度失败: {}", e);
        }
        if let Err(e) = self.send_frame(frame_type::TORQUE, &torques) {
            warn!("发送默认力矩失败: {}", e);
        }

        debug!("O6 手上线");
        Ok(())
    }

    fn close(&self) -> Result<()> {
        self.running.store(false, Ordering::SeqCst);

        // 发送停止命令（速度设为 0）
        let stop_speeds = [0u8; 6];
        if let Err(e) = self.send_frame(frame_type::SPEED, &stop_speeds) {
            debug!("发送停止命令失败: {}", e);
        }

        debug!("O6 手关闭");
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        info!("O6 手 shutdown");
        self.close()?;

        // 关闭 CAN socket
        *self.socket.lock() = None;
        info!("O6 手 CAN 总线已关闭");
        Ok(())
    }
}

impl HandDriver for O6HandDriver {
    fn set_grip(&self, node_id: u8, value: f32) -> Result<()> {
        self.ensure_running()?;
        let clamped = value.clamp(0.0, 1.0);
        *self.grip.lock() = clamped;

        // 将 grip 值（0~1）转换为位置值（0~255）
        let pos_value = (clamped * 255.0) as u8;
        let idx = node_id as usize;
        if idx < 6 {
            let mut positions = self.command_positions.lock();
            positions[idx] = pos_value;
            // 发送位置命令
            if let Err(e) = self.send_frame(frame_type::POSITION, &positions[..]) {
                warn!("发送 grip 位置失败: {}", e);
            }
        }
        Ok(())
    }

    fn get_status(&self, node_id: u8) -> Result<HandStatus> {
        if !self.running.load(Ordering::SeqCst) {
            warn!("读取手状态时未启动");
        }

        let snap = self.snapshot.lock();
        let idx = node_id as usize;
        let grip = if idx < 6 {
            snap.positions[idx].map(|p| p / 255.0).unwrap_or(0.0)
        } else {
            *self.grip.lock()
        };

        Ok(HandStatus {
            timestamp: snap.timestamp.unwrap_or_else(Instant::now),
            grip,
        })
    }

    fn set_positions(&self, positions: &[u8; 6]) -> Result<()> {
        self.ensure_running()?;
        debug!("O6 手设置位置: {:?}", positions);

        // 更新命令缓存
        {
            let mut cmd = self.command_positions.lock();
            cmd.copy_from_slice(positions);
        }

        // 发送 CAN 帧
        self.send_frame(frame_type::POSITION, positions)?;

        // 更新快照
        self.update_snapshot_array("positions", positions);
        Ok(())
    }

    fn set_speeds(&self, speeds: &[u8; 6]) -> Result<()> {
        self.ensure_running()?;
        debug!("O6 手设置速度: {:?}", speeds);

        // 更新命令缓存
        {
            let mut cmd = self.command_speeds.lock();
            cmd.copy_from_slice(speeds);
        }

        // 参考 Python 实现，发送两次以确保生效
        for _ in 0..2 {
            self.send_frame(frame_type::SPEED, speeds)?;
            thread::sleep(Duration::from_millis(1));
        }

        // 更新快照
        self.update_snapshot_array("speeds", speeds);
        Ok(())
    }

    fn set_torques(&self, torques: &[u8; 6]) -> Result<()> {
        self.ensure_running()?;
        debug!("O6 手设置力矩: {:?}", torques);

        // 更新命令缓存
        {
            let mut cmd = self.command_torques.lock();
            cmd.copy_from_slice(torques);
        }

        // 发送 CAN 帧
        self.send_frame(frame_type::TORQUE, torques)?;

        // 更新快照
        self.update_snapshot_array("torques", torques);
        Ok(())
    }

    fn get_snapshot(&self) -> Result<HandSnapshot> {
        if !self.running.load(Ordering::SeqCst) {
            warn!("读取快照时手未启动");
        }
        Ok(self.snapshot.lock().clone_snapshot())
    }

    fn get_full_status(&self) -> Result<HandFullStatus> {
        if !self.running.load(Ordering::SeqCst) {
            warn!("读取完整状态时手未启动");
        }

        let snap = self.snapshot.lock();

        // 将 Option<f32> 转换为 f32，None 用 0.0 替代
        let positions: [f32; 6] = std::array::from_fn(|i| snap.positions[i].unwrap_or(0.0));
        let speeds: [f32; 6] = std::array::from_fn(|i| snap.speeds[i].unwrap_or(0.0));
        let torques: [f32; 6] = std::array::from_fn(|i| snap.torques[i].unwrap_or(0.0));
        let temperatures: [f32; 6] = std::array::from_fn(|i| snap.temperatures[i].unwrap_or(0.0));

        Ok(HandFullStatus {
            timestamp: snap.timestamp.unwrap_or_else(Instant::now),
            positions,
            speeds,
            torques,
            temperatures,
            faults: snap.faults,
        })
    }
}
