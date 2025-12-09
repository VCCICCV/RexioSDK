# RexioSDK

高性能音频域骨架，支持按配置选择 ALSA 或 GStreamer 驱动的麦克风/扬声器；新增 IMU(H30) 串口驱动、相机驱动（V4L2/GStreamer/RealSense 示例）与电机驱动骨架（EU/DM/O6 手）。

## 快速开始

```bash
cargo run
```

默认加载 `assets/configs/audio.toml`，创建驱动注册表并启动第一个麦克风读取一帧数据。

## 配置

配置放在 `assets/configs/*.toml`，音频示例见 `assets/configs/audio.toml`：

```toml
[mod_microphone.mic_alsa]
driver_model = "alsa"
[mod_microphone.mic_alsa.settings]
device = "hw:1,0"
sample_rate = 16000
channels = 1
sample_format = "s16le"

[mod_speaker.spk_gst]
driver_model = "gst"
[mod_speaker.spk_gst.settings]
sample_rate = 48000
channels = 2
format = "S16LE"
```

字段说明：
- `driver_model`: 选择 `alsa` 或 `gst` 驱动。
- `settings`: 透传给具体驱动，常用项包括 `device/sample_rate/channels/sample_format` 等。

IMU 配置见 `assets/configs/imu.toml`：

```toml
[mod_imu.imu_h30]
driver_model = "h30"
[mod_imu.imu_h30.settings]
port = "/dev/ttyUSB0"   # 或使用 bus_prefix 自动探测
baudrate = 460800
timeout_ms = 20
```

相机配置见 `assets/configs/camera.toml`：

```toml
[mod_camera.cam_v4l2]
driver_model = "v4l2"
[mod_camera.cam_v4l2.settings]
device = "/dev/video0"
width = 640
height = 480
pixel_format = "YUYV"

[mod_realsense.rs_d435]
driver_model = "realsense"
[mod_realsense.rs_d435.settings]
width = 640
height = 480
fps = 30
```

电机配置见 `assets/configs/motor.toml`：

```toml
[mod_motor.motor_eu]
driver_model = "eu"
[mod_motor.motor_eu.settings]
bus = "can0"
id = 1

[mod_motor.motor_dm]
driver_model = "dm"
[mod_motor.motor_dm.settings]
bus = "can0"
id = 2

[mod_hand.o6_left]
driver_model = "o6_hand"
[mod_hand.o6_left.settings]
bus = "can0"
id = 3
```

## 设计

- `AudioDomain`: 按模块名管理麦克风/扬声器生命周期，提供 `start_microphone/get_audio_chunk/play_audio_chunk` 等接口。
- `DriverRegistry`: 策略模式工厂，按 driver_model 构造具体驱动。
- `ALSA` 驱动：使用 `alsa` crate，后台线程 + 有界队列，软音量。
- `GStreamer` 驱动：基于 `gstreamer-app` appsrc/appsink，管线可自定义，默认生成低延迟音频链路。
- `IMU(H30)` 驱动：串口后台线程，TLV 解析加速度/角速度/四元数，可按端口或前缀选择设备。
- `相机 (V4L2/GStreamer/RealSense)`：V4L2 mmap 采集；GStreamer appsink 低延迟；RealSense 通过 librealsense 拉取 RGB/Depth。
- `电机 (EU/DM/O6 手)`：提供控制模式/位置/速度/力矩接口及手的抓取开度，当前为骨架实现，便于后续接入总线协议。

## 主要模块

- `src/lib.rs`：对外导出 API。
- `src/audio/config.rs`：TOML 配置加载。
- `src/audio/domain.rs`：音频门面。
- `src/audio/registry.rs`：驱动注册表。
- `src/audio/drivers/`：ALSA/GStreamer 麦克风与扬声器实现。
- `src/imu/`：IMU 配置、门面、注册表与 H30 驱动。
- `src/camera/`：相机配置、门面、注册表与 V4L2/GStreamer/RealSense 驱动。
- `src/motor/`：电机配置、门面、注册表与 EU/DM/O6 手驱动骨架。
