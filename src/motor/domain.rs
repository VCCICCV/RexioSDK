use crate::motor::config::MotorConfig;
use crate::motor::registry::MotorDriverRegistry;
use crate::motor::types::{ControlMode, HandDriver, HandStatus, MotorDriver, MotorStatus};
use anyhow::{Context, Result, anyhow};
use std::collections::HashMap;
use std::sync::Arc;

/// 电机门面：管理 eu/dm 以及 O6 手。
pub struct MotorDomain {
    motor_modules: HashMap<String, Arc<dyn MotorDriver>>,
    hand_modules: HashMap<String, Arc<dyn HandDriver>>,
    joint_map: HashMap<String, JointBinding>,
}

#[derive(Clone)]
struct JointBinding {
    module: String,
    can_id: u8,
    is_hand: bool,
}

impl MotorDomain {
    pub fn from_config(cfg: &MotorConfig, registry: &MotorDriverRegistry) -> Result<Self> {
        let mut motor_modules = HashMap::new();
        for (name, dcfg) in &cfg.mod_motor {
            let drv = registry.build_motor(dcfg)?;
            drv.initialize().with_context(|| format!("初始化电机模块 {name} 失败"))?;
            motor_modules.insert(name.clone(), drv);
        }

        let mut hand_modules = HashMap::new();
        for (name, dcfg) in &cfg.mod_hand {
            let drv = registry.build_hand(dcfg)?;
            drv.initialize().with_context(|| format!("初始化手模块 {name} 失败"))?;
            hand_modules.insert(name.clone(), drv);
        }

        let mut joint_map = HashMap::new();
        for (joint, jcfg) in &cfg.joints {
            let is_hand = cfg.mod_hand.contains_key(&jcfg.module);
            joint_map.insert(
                joint.clone(),
                JointBinding {
                    module: jcfg.module.clone(),
                    can_id: jcfg.can_id,
                    is_hand,
                },
            );
        }

        Ok(Self {
            motor_modules,
            hand_modules,
            joint_map,
        })
    }

    pub fn start_motor(&self, name: &str) -> Result<()> {
        self.motor_modules.get(name).context("未找到电机模块")?.start()
    }

    pub fn set_mode(&self, name: &str, mode: ControlMode) -> Result<()> {
        let binding = self.joint_map.get(name).context("未找到关节映射")?;
        if binding.is_hand {
            anyhow::bail!("该关节绑定的是灵巧手，不能设置电机模式");
        }
        let drv = self
            .motor_modules
            .get(&binding.module)
            .context("未找到电机模块")?;
        drv.set_mode(binding.can_id, mode)
    }

    pub fn command_position(&self, name: &str, position: f32, velocity: f32) -> Result<()> {
        let binding = self.joint_map.get(name).context("未找到关节映射")?;
        if binding.is_hand {
            return Err(anyhow!("该关节绑定的是灵巧手，不能发电机位置"));
        }
        let drv = self
            .motor_modules
            .get(&binding.module)
            .context("未找到电机模块")?;
        drv.command_position(binding.can_id, position, velocity)
    }

    pub fn command_velocity(&self, name: &str, velocity: f32) -> Result<()> {
        let binding = self.joint_map.get(name).context("未找到关节映射")?;
        if binding.is_hand {
            return Err(anyhow!("该关节绑定的是灵巧手，不能发电机速度"));
        }
        let drv = self
            .motor_modules
            .get(&binding.module)
            .context("未找到电机模块")?;
        drv.command_velocity(binding.can_id, velocity)
    }

    pub fn command_torque(&self, name: &str, torque: f32) -> Result<()> {
        let binding = self.joint_map.get(name).context("未找到关节映射")?;
        if binding.is_hand {
            return Err(anyhow!("该关节绑定的是灵巧手，不能发电机力矩"));
        }
        let drv = self
            .motor_modules
            .get(&binding.module)
            .context("未找到电机模块")?;
        drv.command_torque(binding.can_id, torque)
    }

    pub fn status(&self, name: &str) -> Result<MotorStatus> {
        let binding = self.joint_map.get(name).context("未找到关节映射")?;
        if binding.is_hand {
            return Err(anyhow!("该关节绑定的是灵巧手，不能查询电机状态"));
        }
        let drv = self
            .motor_modules
            .get(&binding.module)
            .context("未找到电机模块")?;
        drv.get_status(binding.can_id)
    }

    pub fn close_motor(&self, name: &str) -> Result<()> {
        if let Some(binding) = self.joint_map.get(name) {
            if binding.is_hand {
                return Ok(());
            }
            if let Some(drv) = self.motor_modules.get(&binding.module) {
                drv.close()?;
            }
        }
        Ok(())
    }

    pub fn start_hand(&self, name: &str) -> Result<()> {
        let binding = self.joint_map.get(name).context("未找到关节映射")?;
        let drv = self
            .hand_modules
            .get(&binding.module)
            .context("未找到手模块")?;
        drv.start()
    }

    pub fn set_grip(&self, name: &str, value: f32) -> Result<()> {
        let binding = self.joint_map.get(name).context("未找到关节映射")?;
        let drv = self
            .hand_modules
            .get(&binding.module)
            .context("未找到手模块")?;
        drv.set_grip(binding.can_id, value)
    }

    pub fn hand_status(&self, name: &str) -> Result<HandStatus> {
        let binding = self.joint_map.get(name).context("未找到关节映射")?;
        let drv = self
            .hand_modules
            .get(&binding.module)
            .context("未找到手模块")?;
        drv.get_status(binding.can_id)
    }

    pub fn shutdown_all(&self) -> Result<()> {
        for (name, m) in &self.motor_modules {
            m.shutdown().with_context(|| format!("关闭电机模块 {name} 失败"))?;
        }
        for (name, h) in &self.hand_modules {
            h.shutdown().with_context(|| format!("关闭手模块 {name} 失败"))?;
        }
        Ok(())
    }
}
