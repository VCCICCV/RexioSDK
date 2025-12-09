use crate::camera::config::DriverConfig;
use crate::camera::drivers::V4l2CameraDriver;
#[cfg(feature = "gst")]
use crate::camera::drivers::GstCameraDriver;
#[cfg(feature = "realsense")]
use crate::camera::drivers::RealsenseDriver;
use crate::camera::types::{CameraDriver, DepthCameraDriver};
use anyhow::{anyhow, bail, Result};
use std::collections::HashMap;
use std::sync::Arc;

type CamBuilder = dyn Fn(&DriverConfig) -> Result<Arc<dyn CameraDriver>> + Send + Sync;
type DepthBuilder = dyn Fn(&DriverConfig) -> Result<Arc<dyn DepthCameraDriver>> + Send + Sync;

/// 相机驱动注册表，按 driver_model 选择具体实现。
pub struct CameraDriverRegistry {
    camera_builders: HashMap<String, Arc<CamBuilder>>,
    realsense_builders: HashMap<String, Arc<DepthBuilder>>,
}

impl CameraDriverRegistry {
    pub fn new() -> Self {
        Self {
            camera_builders: HashMap::new(),
            realsense_builders: HashMap::new(),
        }
    }

    pub fn with_defaults() -> Result<Self> {
        let mut reg = Self::new();
        reg.register_camera("v4l2", Arc::new(|cfg| Ok(Arc::new(V4l2CameraDriver::new(cfg)?))));
        #[cfg(feature = "gst")]
        reg.register_camera("gst", Arc::new(|cfg| Ok(Arc::new(GstCameraDriver::new(cfg)?))));
        #[cfg(feature = "realsense")]
        reg.register_realsense("realsense", Arc::new(|cfg| Ok(Arc::new(RealsenseDriver::new(cfg)?))));
        Ok(reg)
    }

    pub fn register_camera(&mut self, name: &str, builder: Arc<CamBuilder>) {
        self.camera_builders.insert(name.to_string(), builder);
    }

    pub fn register_realsense(&mut self, name: &str, builder: Arc<DepthBuilder>) {
        self.realsense_builders.insert(name.to_string(), builder);
    }

    pub fn build_camera(&self, cfg: &DriverConfig) -> Result<Arc<dyn CameraDriver>> {
        let Some(builder) = self.camera_builders.get(&cfg.driver_model) else {
            bail!("未知相机驱动 {}", cfg.driver_model)
        };
        builder(cfg)
    }

    pub fn build_realsense(&self, cfg: &DriverConfig) -> Result<Arc<dyn DepthCameraDriver>> {
        let Some(builder) = self.realsense_builders.get(&cfg.driver_model) else {
            bail!("未知深度相机驱动 {}", cfg.driver_model)
        };
        builder(cfg)
    }
}

#[cfg(not(feature = "realsense"))]
pub struct RealsenseDriver;

#[cfg(not(feature = "realsense"))]
impl RealsenseDriver {
    pub fn new(_cfg: &DriverConfig) -> Result<Self> {
        Err(anyhow!("realsense feature 未启用"))
    }
}
