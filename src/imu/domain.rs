use crate::imu::config::ImuConfig;
use crate::imu::registry::ImuDriverRegistry;
use crate::imu::types::{ImuDriver, ImuSample};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::sync::Arc;

/// IMU 门面，按模块名管理具体驱动。
pub struct ImuDomain {
    drivers: HashMap<String, Arc<dyn ImuDriver>>,
}

impl ImuDomain {
    pub fn from_config(config: &ImuConfig, registry: &ImuDriverRegistry) -> Result<Self> {
        let mut drivers = HashMap::new();
        for (name, cfg) in &config.mod_imu {
            let driver = registry.build(cfg)?;
            driver.initialize().with_context(|| format!("初始化 IMU {name} 失败"))?;
            drivers.insert(name.clone(), driver);
        }
        Ok(Self { drivers })
    }

    pub fn start(&self, name: &str) -> Result<()> {
        self.drivers
            .get(name)
            .context("未找到 IMU 模块")?
            .start()
    }

    pub fn close(&self, name: &str) -> Result<()> {
        self.drivers
            .get(name)
            .context("未找到 IMU 模块")?
            .close()
    }

    pub fn next_sample(&self, name: &str, timeout_ms: u64) -> Result<ImuSample> {
        self.drivers
            .get(name)
            .context("未找到 IMU 模块")?
            .next_sample(timeout_ms)
    }

    pub fn shutdown_all(&self) -> Result<()> {
        for (name, driver) in &self.drivers {
            driver.shutdown().with_context(|| format!("关闭 IMU {name} 失败"))?;
        }
        Ok(())
    }
}
