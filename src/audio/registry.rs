use crate::audio::config::DriverConfig;
use crate::audio::drivers::{AlsaMicrophoneDriver, AlsaSpeakerDriver};
#[cfg(feature = "gst")]
use crate::audio::drivers::{GstMicrophoneDriver, GstSpeakerDriver, init_gst_once};
use crate::audio::types::{MicrophoneDriver, SpeakerDriver};
use anyhow::{bail, Result};
#[cfg(feature = "gst")]
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::sync::Arc;

type MicBuilder = dyn Fn(&DriverConfig) -> Result<Arc<dyn MicrophoneDriver>> + Send + Sync;
type SpkBuilder = dyn Fn(&DriverConfig) -> Result<Arc<dyn SpeakerDriver>> + Send + Sync;

/// Registry of audio driver factories, namespaced per domain.
pub struct DriverRegistry {
    mic_builders: HashMap<String, Arc<MicBuilder>>,
    spk_builders: HashMap<String, Arc<SpkBuilder>>,
}

impl DriverRegistry {
    pub fn new() -> Self {
        Self {
            mic_builders: HashMap::new(),
            spk_builders: HashMap::new(),
        }
    }

    pub fn with_defaults() -> Result<Self> {
        #[cfg(feature = "gst")]
        static GST_INIT: Lazy<()> = Lazy::new(|| {
            let _ = init_gst_once();
        });
        let mut reg = Self::new();
        reg.register_mic("alsa", Arc::new(|cfg| Ok(Arc::new(AlsaMicrophoneDriver::new(cfg)?))));
        reg.register_spk("alsa", Arc::new(|cfg| Ok(Arc::new(AlsaSpeakerDriver::new(cfg)?))));

        #[cfg(feature = "gst")]
        reg.register_mic("gst", Arc::new(|cfg| {
            Lazy::force(&GST_INIT);
            Ok(Arc::new(GstMicrophoneDriver::new(cfg)?))
        }));
        #[cfg(feature = "gst")]
        reg.register_spk("gst", Arc::new(|cfg| {
            Lazy::force(&GST_INIT);
            Ok(Arc::new(GstSpeakerDriver::new(cfg)?))
        }));
        Ok(reg)
    }

    pub fn register_mic(&mut self, name: &str, builder: Arc<MicBuilder>) {
        self.mic_builders.insert(name.to_string(), builder);
    }

    pub fn register_spk(&mut self, name: &str, builder: Arc<SpkBuilder>) {
        self.spk_builders.insert(name.to_string(), builder);
    }

    pub fn build_mic(&self, cfg: &DriverConfig) -> Result<Arc<dyn MicrophoneDriver>> {
        let Some(builder) = self.mic_builders.get(&cfg.driver_model) else {
            bail!("unknown microphone driver {}", cfg.driver_model)
        };
        builder(cfg)
    }

    pub fn build_spk(&self, cfg: &DriverConfig) -> Result<Arc<dyn SpeakerDriver>> {
        let Some(builder) = self.spk_builders.get(&cfg.driver_model) else {
            bail!("unknown speaker driver {}", cfg.driver_model)
        };
        builder(cfg)
    }
}
