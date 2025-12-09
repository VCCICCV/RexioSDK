use crate::motor::config::MotorDriverConfig;
use crate::motor::drivers::{DmMotorDriver, EuMotorDriver, O6HandDriver};
use crate::motor::types::{HandDriver, MotorDriver};
use anyhow::{bail, Result};
use std::collections::HashMap;
use std::sync::Arc;

type MotorBuilder = dyn Fn(&MotorDriverConfig) -> Result<Arc<dyn MotorDriver>> + Send + Sync;
type HandBuilder = dyn Fn(&MotorDriverConfig) -> Result<Arc<dyn HandDriver>> + Send + Sync;

/// 电机驱动注册表，按 driver_model 选择 eu/dm/o6。
pub struct MotorDriverRegistry {
    motor_builders: HashMap<String, Arc<MotorBuilder>>,
    hand_builders: HashMap<String, Arc<HandBuilder>>,
}

impl MotorDriverRegistry {
    pub fn new() -> Self {
        Self {
            motor_builders: HashMap::new(),
            hand_builders: HashMap::new(),
        }
    }

    pub fn with_defaults() -> Result<Self> {
        let mut reg = Self::new();
        reg.register_motor("eu", Arc::new(|cfg| Ok(Arc::new(EuMotorDriver::new(cfg)?))));
        reg.register_motor("dm", Arc::new(|cfg| Ok(Arc::new(DmMotorDriver::new(cfg)?))));
        reg.register_hand("o6_hand", Arc::new(|cfg| Ok(Arc::new(O6HandDriver::new(cfg)?))));
        Ok(reg)
    }

    pub fn register_motor(&mut self, name: &str, builder: Arc<MotorBuilder>) {
        self.motor_builders.insert(name.to_string(), builder);
    }

    pub fn register_hand(&mut self, name: &str, builder: Arc<HandBuilder>) {
        self.hand_builders.insert(name.to_string(), builder);
    }

    pub fn build_motor(&self, cfg: &MotorDriverConfig) -> Result<Arc<dyn MotorDriver>> {
        let Some(builder) = self.motor_builders.get(&cfg.driver_model) else {
            bail!("未知电机驱动 {}", cfg.driver_model)
        };
        builder(cfg)
    }

    pub fn build_hand(&self, cfg: &MotorDriverConfig) -> Result<Arc<dyn HandDriver>> {
        let Some(builder) = self.hand_builders.get(&cfg.driver_model) else {
            bail!("未知灵巧手驱动 {}", cfg.driver_model)
        };
        builder(cfg)
    }
}
