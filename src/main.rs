use anyhow::Result;
use rexiosdk::audio::config::{default_config_path, AudioConfig};
use rexiosdk::audio::{AudioDomain, DriverRegistry};
use rexiosdk::imu::config::{default_config_path as imu_config_path, ImuConfig};
use rexiosdk::imu::{ImuDomain, ImuDriverRegistry};
use rexiosdk::camera::config::{default_config_path as cam_config_path, CameraConfig};
use rexiosdk::camera::CameraDriverRegistry;
use rexiosdk::motor::config::{default_config_path as motor_config_path, MotorConfig};
use rexiosdk::motor::{ControlMode, MotorDomain, MotorDriverRegistry};

fn main() -> Result<()> {
    // Load default config under assets/configs/audio.toml
    let root = env!("CARGO_MANIFEST_DIR");
    let config_path = default_config_path(root, None)?;
    let config = AudioConfig::load_from(&config_path)?;
    let registry = DriverRegistry::with_defaults()?;
    let audio = AudioDomain::from_config(&config, &registry)?;

    // Demo: start first microphone and pull one chunk
    if let Some((mic_name, _)) = config.mod_microphone.iter().next() {
        audio.start_microphone(mic_name)?;
        let chunk = audio.get_audio_chunk(mic_name, 500, None)?;
        println!(
            "Got audio chunk from {mic_name}: {} bytes @{}Hz/{}ch",
            chunk.data.len(),
            chunk.sample_rate,
            chunk.channels
        );
    } else {
        println!("No microphones configured");
    }

    // IMU 示例：如果存在 imu.toml 则尝试读取一帧
    if let Ok(imu_path) = imu_config_path(root, Some("imu")) {
        if imu_path.exists() {
            let imu_cfg = ImuConfig::load_from(&imu_path)?;
            let imu_registry = ImuDriverRegistry::with_defaults()?;
            let imu = ImuDomain::from_config(&imu_cfg, &imu_registry)?;
            if let Some((name, _)) = imu_cfg.mod_imu.iter().next() {
                imu.start(name)?;
                let sample = imu.next_sample(name, 200)?;
                println!(
                    "IMU {name} acc=({:.3},{:.3},{:.3}) gyro=({:.3},{:.3},{:.3})",
                    sample.acceleration[0],
                    sample.acceleration[1],
                    sample.acceleration[2],
                    sample.angular_velocity[0],
                    sample.angular_velocity[1],
                    sample.angular_velocity[2]
                );
            }
        }
    }

    // 相机示例：存在 camera.toml 时尝试拉取一帧（普通相机）
    if let Ok(cam_path) = cam_config_path(root, Some("camera")) {
        if cam_path.exists() {
            let cam_cfg = CameraConfig::load_from(&cam_path)?;
            let cam_registry = CameraDriverRegistry::with_defaults()?;
            let cams = rexiosdk::camera::CameraDomain::from_config(&cam_cfg, &cam_registry)?;
            if let Some((name, _)) = cam_cfg.mod_camera.iter().next() {
                cams.start_camera(name)?;
                let frame = cams.next_frame(name, 500)?;
                println!(
                    "Camera {name} frame {}x{} fmt={:?} bytes={}",
                    frame.width,
                    frame.height,
                    frame.format,
                    frame.data.len()
                );
            }
        }
    }

    // 电机示例：存在 motor.toml 时演示设置模式与查询状态（仅骨架）
    if let Ok(motor_path) = motor_config_path(root, Some("motor")) {
        if motor_path.exists() {
            let motor_cfg = MotorConfig::load_from(&motor_path)?;
            let motor_registry = MotorDriverRegistry::with_defaults()?;
            let motors = MotorDomain::from_config(&motor_cfg, &motor_registry)?;
            if let Some((name, _)) = motor_cfg.mod_motor.iter().next() {
                motors.start_motor(name)?;
                motors.set_mode(name, ControlMode::Position)?;
                motors.command_position(name, 1.0, 0.5)?;
                let status = motors.status(name)?;
                println!(
                    "Motor {name} pos={:.2} vel={:.2} torque={:.2} mode={:?}",
                    status.position, status.velocity, status.torque, status.mode
                );
            }
        }
    }
    Ok(())
}
