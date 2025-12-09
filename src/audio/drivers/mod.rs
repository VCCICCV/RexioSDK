mod alsa_mic;
mod alsa_speaker;
#[cfg(feature = "gst")]
mod gst_mic;
#[cfg(feature = "gst")]
mod gst_speaker;

pub use alsa_mic::AlsaMicrophoneDriver;
pub use alsa_speaker::AlsaSpeakerDriver;
#[cfg(feature = "gst")]
pub use gst_mic::GstMicrophoneDriver;
#[cfg(feature = "gst")]
pub use gst_speaker::GstSpeakerDriver;

#[cfg(feature = "gst")]
use once_cell::sync::OnceCell;

/// Initialize GStreamer once (safe to call multiple times).
#[cfg(feature = "gst")]
pub fn init_gst_once() -> Result<(), anyhow::Error> {
    static ONCE: OnceCell<Result<(), anyhow::Error>> = OnceCell::new();
    ONCE
        .get_or_init(|| gstreamer::init().map_err(anyhow::Error::new))
        .clone()
}

#[cfg(not(feature = "gst"))]
pub fn init_gst_once() -> Result<(), anyhow::Error> {
    Err(anyhow::anyhow!("gst feature is disabled"))
}
