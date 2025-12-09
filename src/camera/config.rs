use anyhow::{Context, Result};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

/// 单个相机模块的驱动配置。
#[derive(Debug, Clone, Deserialize)]
pub struct DriverConfig {
    pub driver_model: String,
    #[serde(default = "empty_settings")]
    pub settings: toml::Value,
}

fn empty_settings() -> toml::Value {
    toml::Value::Table(Default::default())
}

/// 相机总配置，支持普通相机与深度相机。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CameraConfig {
    #[serde(default)]
    pub mod_camera: HashMap<String, DriverConfig>,
    #[serde(default)]
    pub mod_realsense: HashMap<String, DriverConfig>,
}

impl CameraConfig {
    /// 从文件加载 TOML 配置。
    pub fn load_from(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let content = fs::read_to_string(path).with_context(|| format!("读取配置 {}", path.display()))?;
        toml::from_str(&content).with_context(|| format!("解析配置 {}", path.display()))
    }
}

/// 默认配置路径，优先 camera.toml。
pub fn default_config_path(root: impl AsRef<Path>, name: Option<&str>) -> Result<PathBuf> {
    let root = root.as_ref();
    let assets = root.join("assets").join("configs");
    if let Some(name) = name {
        return Ok(assets.join(format!("{name}.toml")));
    }
    let cam_path = assets.join("camera.toml");
    if cam_path.exists() {
        return Ok(cam_path);
    }
    let mut entries = fs::read_dir(&assets).with_context(|| format!("读取目录 {}", assets.display()))?;
    if let Some(entry) = entries.next() {
        return Ok(entry?.path());
    }
    anyhow::bail!("未找到可用的相机配置文件，目录 {}", assets.display())
}
