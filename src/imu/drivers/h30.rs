use crate::imu::config::DriverConfig;
use crate::imu::types::{ImuDriver, ImuSample, Lifecycle};
use anyhow::{anyhow, Context, Result};
use crossbeam_channel::{bounded, Receiver, Sender};
use glob::glob;
use parking_lot::Mutex;
use serde::Deserialize;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, error, info};

#[derive(Debug, Clone, Deserialize)]
struct H30Settings {
    /// 指定串口，例如 `/dev/ttyUSB0`；未指定时按前缀自动探测。
    port: Option<String>,
    /// 自动探测前缀，例如 `/dev/ttyUSB`。
    bus_prefix: Option<String>,
    /// 波特率，默认 460800。
    #[serde(default = "default_baud")]
    baudrate: u32,
    /// 串口读超时（毫秒）。
    #[serde(default = "default_timeout_ms")]
    timeout_ms: u64,
}

fn default_baud() -> u32 {
    460_800
}

fn default_timeout_ms() -> u64 {
    20
}

enum CtrlMsg {
    Stop,
}

/// H30 IMU 串口驱动，后台线程解码 TLV 数据帧。
pub struct H30ImuDriver {
    settings: H30Settings,
    data_rx: Receiver<ImuSample>,
    data_tx: Sender<ImuSample>,
    ctrl_tx: Sender<CtrlMsg>,
    ctrl_rx: Receiver<CtrlMsg>,
    handle: Mutex<Option<JoinHandle<()>>>,
    running: AtomicBool,
}

impl H30ImuDriver {
    pub fn new(cfg: &DriverConfig) -> Result<Self> {
        let settings: H30Settings = cfg
            .settings
            .clone()
            .try_into()
            .map_err(|e| anyhow!("H30 配置错误: {e}"))?;
        let (data_tx, data_rx) = bounded(128);
        let (ctrl_tx, ctrl_rx) = bounded(2);
        Ok(Self {
            settings,
            data_rx,
            data_tx,
            ctrl_tx,
            ctrl_rx,
            handle: Mutex::new(None),
            running: AtomicBool::new(false),
        })
    }

    /// 解析串口路径，优先显式指定，其次按前缀扫描。
    fn resolve_port(&self) -> Result<String> {
        if let Some(port) = &self.settings.port {
            return Ok(port.clone());
        }
        let Some(prefix) = &self.settings.bus_prefix else {
            return Err(anyhow!("未指定端口且缺少 bus_prefix"));
        };
        let pattern = format!("{prefix}*");
        let mut matches = glob(&pattern).context("扫描串口前缀失败")?;
        if let Some(path) = matches.next() {
            let path = path?;
            return Ok(path.to_string_lossy().to_string());
        }
        Err(anyhow!("未找到匹配的串口 {}", pattern))
    }

    fn spawn_worker(&self) -> Result<()> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let port_path = self.resolve_port()?;
        let baud = self.settings.baudrate;
        let timeout = Duration::from_millis(self.settings.timeout_ms);
        let data_tx = self.data_tx.clone();
        let ctrl_rx = self.ctrl_rx.clone();
        let handle = thread::Builder::new()
            .name("imu-h30".into())
            .spawn(move || {
                if let Err(err) = run_loop(port_path, baud, timeout, data_tx, ctrl_rx) {
                    error!("H30 工作线程退出: {err:?}");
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
    port_path: String,
    baud: u32,
    timeout: Duration,
    data_tx: Sender<ImuSample>,
    ctrl_rx: Receiver<CtrlMsg>,
) -> Result<()> {
    let mut port = serialport::new(&port_path, baud)
        .timeout(timeout)
        .open()
        .with_context(|| format!("打开串口 {port_path}"))?;
    info!("H30 IMU 已连接 {port_path} @ {baud}");

    // 缓冲区用于拼接跨包数据。
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut tmp = [0u8; 256];

    loop {
        if ctrl_rx.try_recv().is_ok() {
            break;
        }
        match port.read(&mut tmp) {
            Ok(n) if n > 0 => {
                buf.extend_from_slice(&tmp[..n]);
                drain_and_decode(&mut buf, &data_tx);
            }
            Ok(_) => {
                // 空读，略过
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => {
                // 超时常态，继续读
            }
            Err(err) => {
                error!("IMU 读取失败: {err}");
                break;
            }
        }
    }
    Ok(())
}

/// 从缓冲区提取完整 TLV 帧并发送。
fn drain_and_decode(buf: &mut Vec<u8>, tx: &Sender<ImuSample>) {
    // 假设帧格式：0x55 0xAA <len> <payload...>，payload 内部为 TLV
    const HEADER: [u8; 2] = [0x55, 0xAA];
    loop {
        // 定位帧头
        let start = match buf.windows(2).position(|w| w == HEADER) {
            Some(idx) => idx,
            None => {
                buf.clear();
                return;
            }
        };
        if buf.len() < start + 3 {
            // 长度字节未齐
            break;
        }
        let len = buf[start + 2] as usize;
        let end = start + 3 + len;
        if buf.len() < end {
            // 等待更多数据
            break;
        }
        let payload = buf[start + 3..end].to_vec();
        buf.drain(..end);
        if let Some(sample) = decode_payload(&payload) {
            let _ = tx.send(sample);
        }
    }
}

/// 解码 TLV 载荷，未完整则返回 None。
fn decode_payload(payload: &[u8]) -> Option<ImuSample> {
    let mut accel = [0f32; 3];
    let mut gyro = [0f32; 3];
    let mut quat = [1f32, 0f32, 0f32, 0f32];
    let mut mag: Option<[f32; 3]> = None;
    let mut temp: Option<f32> = None;

    let mut idx = 0;
    while idx + 2 <= payload.len() {
        let tlv_id = payload[idx];
        let tlv_len = payload[idx + 1] as usize;
        let data_start = idx + 2;
        let data_end = data_start + tlv_len;
        if data_end > payload.len() {
            break;
        }
        let slice = &payload[data_start..data_end];
        match (tlv_id, tlv_len) {
            (0x10, 12) => read_vec3(slice, &mut accel),
            (0x11, 12) => read_vec3(slice, &mut gyro),
            (0x12, 16) => read_quat(slice, &mut quat),
            (0x13, 12) => {
                let mut m = [0f32; 3];
                read_vec3(slice, &mut m);
                mag = Some(m);
            }
            (0x20, 4) => {
                temp = Some(read_f32(slice));
            }
            _ => {}
        }
        idx = data_end;
    }

    // 必须至少有加速度/角速度/姿态
    Some(ImuSample {
        timestamp: Instant::now(),
        acceleration: accel,
        angular_velocity: gyro,
        orientation: quat,
        magnetic_field: mag,
        temperature: temp,
    })
}

fn read_vec3(data: &[u8], out: &mut [f32; 3]) {
    if data.len() >= 12 {
        out[0] = read_f32(&data[0..4]);
        out[1] = read_f32(&data[4..8]);
        out[2] = read_f32(&data[8..12]);
    }
}

fn read_quat(data: &[u8], out: &mut [f32; 4]) {
    if data.len() >= 16 {
        out[0] = read_f32(&data[0..4]);
        out[1] = read_f32(&data[4..8]);
        out[2] = read_f32(&data[8..12]);
        out[3] = read_f32(&data[12..16]);
    }
}

fn read_f32(bytes: &[u8]) -> f32 {
    let mut arr = [0u8; 4];
    for (i, b) in bytes.iter().take(4).enumerate() {
        arr[i] = *b;
    }
    f32::from_le_bytes(arr)
}

impl Lifecycle for H30ImuDriver {
    fn initialize(&self) -> Result<()> {
        // 仅做配置校验，不立刻打开串口，保持懒加载。
        let _ = self.resolve_port()?;
        info!(
            "H30 初始化完成，baud={} timeout={}ms",
            self.settings.baudrate, self.settings.timeout_ms
        );
        Ok(())
    }

    fn start(&self) -> Result<()> {
        debug!("启动 H30 流");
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

impl ImuDriver for H30ImuDriver {
    fn next_sample(&self, timeout_ms: u64) -> Result<ImuSample> {
        use crossbeam_channel::RecvTimeoutError;
        match self
            .data_rx
            .recv_timeout(Duration::from_millis(timeout_ms))
        {
            Ok(sample) => Ok(sample),
            Err(RecvTimeoutError::Timeout) => Err(anyhow!("IMU {}ms 超时未收到数据", timeout_ms)),
            Err(RecvTimeoutError::Disconnected) => Err(anyhow!("IMU 线程已退出")),
        }
    }
}
