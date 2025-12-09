use crate::camera::config::CameraConfig;
use crate::camera::registry::CameraDriverRegistry;
use crate::camera::types::{CameraDriver, DepthCameraDriver, Frame};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::sync::Arc;

/// 相机门面，按模块名管理普通相机与 RealSense 深度相机。
pub struct CameraDomain {
    cameras: HashMap<String, Arc<dyn CameraDriver>>,
    realsense: HashMap<String, Arc<dyn DepthCameraDriver>>,
}

impl CameraDomain {
    pub fn from_config(config: &CameraConfig, registry: &CameraDriverRegistry) -> Result<Self> {
        let mut cameras = HashMap::new();
        for (name, cfg) in &config.mod_camera {
            let driver = registry.build_camera(cfg)?;
            driver.initialize().with_context(|| format!("初始化相机 {name} 失败"))?;
            cameras.insert(name.clone(), driver);
        }

        let mut realsense = HashMap::new();
        for (name, cfg) in &config.mod_realsense {
            let driver = registry.build_realsense(cfg)?;
            driver.initialize().with_context(|| format!("初始化深度相机 {name} 失败"))?;
            realsense.insert(name.clone(), driver);
        }

        Ok(Self { cameras, realsense })
    }

    pub fn start_camera(&self, name: &str) -> Result<()> {
        self.cameras
            .get(name)
            .context("未找到相机模块")?
            .start()
    }

    pub fn next_frame(&self, name: &str, timeout_ms: u64) -> Result<Frame> {
        self.cameras
            .get(name)
            .context("未找到相机模块")?
            .next_frame(timeout_ms)
    }

    pub fn close_camera(&self, name: &str) -> Result<()> {
        self.cameras
            .get(name)
            .context("未找到相机模块")?
            .close()
    }

    pub fn start_realsense(&self, name: &str) -> Result<()> {
        self.realsense
            .get(name)
            .context("未找到深度相机模块")?
            .start()
    }

    pub fn next_rgb(&self, name: &str, timeout_ms: u64) -> Result<Frame> {
        self.realsense
            .get(name)
            .context("未找到深度相机模块")?
            .next_rgb_frame(timeout_ms)
    }

    pub fn next_depth(&self, name: &str, timeout_ms: u64) -> Result<Frame> {
        self.realsense
            .get(name)
            .context("未找到深度相机模块")?
            .next_depth_frame(timeout_ms)
    }

    pub fn shutdown_all(&self) -> Result<()> {
        for (name, cam) in &self.cameras {
            cam.shutdown().with_context(|| format!("关闭相机 {name} 失败"))?;
        }
        for (name, rs) in &self.realsense {
            rs.shutdown().with_context(|| format!("关闭深度相机 {name} 失败"))?;
        }
        Ok(())
    }
}
