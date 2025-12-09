use anyhow::{Context, Result};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

/// 单个电机/手的驱动配置。
#[derive(Debug, Clone, Deserialize)]
pub struct MotorDriverConfig {
    pub driver_model: String,
    #[serde(default = "empty_settings")]
    pub settings: toml::Value,
}

fn empty_settings() -> toml::Value {
    toml::Value::Table(Default::default())
}

/// 顶层电机配置，包含常规关节与灵巧手。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MotorConfig {
    #[serde(default)]
    pub mod_motor: HashMap<String, MotorDriverConfig>,
    #[serde(default)]
    pub mod_hand: HashMap<String, MotorDriverConfig>,
    #[serde(default)]
    pub joints: HashMap<String, JointConfig>,
}

/// 关节到模块/节点的映射。
#[derive(Debug, Clone, Deserialize)]
pub struct JointConfig {
    /// 使用的驱动模块名（对应 mod_motor 或 mod_hand 下的 key）
    pub module: String,
    /// CAN/RS485 节点 ID
    pub can_id: u8,
}

impl MotorConfig {
    /// 从 TOML 文件加载配置。
    pub fn load_from(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let content = fs::read_to_string(path).with_context(|| format!("读取配置 {}", path.display()))?;
        toml::from_str(&content).with_context(|| format!("解析配置 {}", path.display()))
    }
}

/// 默认路径：camera/imu 同样规则，优先 motor.toml。
pub fn default_config_path(root: impl AsRef<Path>, name: Option<&str>) -> Result<PathBuf> {
    let root = root.as_ref();
    let assets = root.join("assets").join("configs");
    if let Some(name) = name {
        return Ok(assets.join(format!("{name}.toml")));
    }
    let motor_path = assets.join("motor.toml");
    if motor_path.exists() {
        return Ok(motor_path);
    }
    let mut entries = fs::read_dir(&assets).with_context(|| format!("读取目录 {}", assets.display()))?;
    if let Some(entry) = entries.next() {
        return Ok(entry?.path());
    }
    anyhow::bail!("未找到电机配置文件，目录 {}", assets.display())
}
