use crate::imu::config::DriverConfig;
use crate::imu::drivers::H30ImuDriver;
use crate::imu::types::ImuDriver;
use anyhow::{bail, Result};
use std::collections::HashMap;
use std::sync::Arc;

type ImuBuilder = dyn Fn(&DriverConfig) -> Result<Arc<dyn ImuDriver>> + Send + Sync;

/// IMU 驱动注册表，按 driver_model 选择具体实现。
pub struct ImuDriverRegistry {
    builders: HashMap<String, Arc<ImuBuilder>>,
}

impl ImuDriverRegistry {
    pub fn new() -> Self {
        Self {
            builders: HashMap::new(),
        }
    }

    pub fn with_defaults() -> Result<Self> {
        let mut reg = Self::new();
        reg.register("h30", Arc::new(|cfg| Ok(Arc::new(H30ImuDriver::new(cfg)?))));
        Ok(reg)
    }

    pub fn register(&mut self, name: &str, builder: Arc<ImuBuilder>) {
        self.builders.insert(name.to_string(), builder);
    }

    pub fn build(&self, cfg: &DriverConfig) -> Result<Arc<dyn ImuDriver>> {
        let Some(builder) = self.builders.get(&cfg.driver_model) else {
            bail!("未知的 IMU 驱动 {}", cfg.driver_model)
        };
        builder(cfg)
    }
}
