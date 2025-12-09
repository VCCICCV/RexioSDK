pub mod audio;
pub mod camera;
pub mod imu;
pub mod motor;

pub use audio::{
    config::{AudioConfig, DriverConfig},
    domain::AudioDomain,
    registry::DriverRegistry,
    types::{AudioChunk, SampleFormat},
};
pub use camera::{
    config::CameraConfig,
    domain::CameraDomain,
    registry::CameraDriverRegistry,
    types::{Frame, PixelFormat},
};
pub use imu::{
    config::ImuConfig,
    domain::ImuDomain,
    registry::ImuDriverRegistry,
    types::{ImuDriver, ImuSample},
};
pub use motor::{
    config::{MotorConfig, MotorDriverConfig},
    domain::MotorDomain,
    registry::MotorDriverRegistry,
    types::{ControlMode, HandDriver, HandStatus, MotorDriver, MotorStatus},
};
