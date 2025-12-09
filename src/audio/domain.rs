use crate::audio::config::AudioConfig;
use crate::audio::registry::DriverRegistry;
use crate::audio::types::{AudioChunk, MicrophoneDriver, SampleFormat, SpeakerDriver};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::sync::Arc;

/// Audio domain façade that manages microphone/speaker drivers by module name.
pub struct AudioDomain {
    microphones: HashMap<String, Arc<dyn MicrophoneDriver>>,
    speakers: HashMap<String, Arc<dyn SpeakerDriver>>,
}

impl AudioDomain {
    pub fn from_config(config: &AudioConfig, registry: &DriverRegistry) -> Result<Self> {
        let mut microphones = HashMap::new();
        for (name, cfg) in &config.mod_microphone {
            let driver = registry.build_mic(cfg)?;
            driver.initialize().with_context(|| format!("mic {name} initialize"))?;
            microphones.insert(name.clone(), driver);
        }

        let mut speakers = HashMap::new();
        for (name, cfg) in &config.mod_speaker {
            let driver = registry.build_spk(cfg)?;
            driver.initialize().with_context(|| format!("speaker {name} initialize"))?;
            speakers.insert(name.clone(), driver);
        }

        Ok(Self { microphones, speakers })
    }

    pub fn start_microphone(&self, name: &str) -> Result<()> {
        self.microphones
            .get(name)
            .context("microphone not found")?
            .start()
    }

    pub fn stop_microphone(&self, name: &str) -> Result<()> {
        self.microphones
            .get(name)
            .context("microphone not found")?
            .close()
    }

    pub fn get_audio_chunk(
        &self,
        name: &str,
        timeout_ms: u64,
        format: Option<SampleFormat>,
    ) -> Result<AudioChunk> {
        self.microphones
            .get(name)
            .context("microphone not found")?
            .next_chunk(timeout_ms, format)
    }

    pub fn play_audio_chunk(&self, name: &str, chunk: AudioChunk) -> Result<()> {
        self.speakers
            .get(name)
            .context("speaker not found")?
            .play_chunk(chunk)
    }

    pub fn flush_speaker(&self, name: &str) -> Result<()> {
        self.speakers
            .get(name)
            .context("speaker not found")?
            .flush()
    }

    pub fn shutdown_all(&self) -> Result<()> {
        for (name, mic) in &self.microphones {
            mic.shutdown().with_context(|| format!("microphone {name} shutdown"))?;
        }
        for (name, spk) in &self.speakers {
            spk.shutdown().with_context(|| format!("speaker {name} shutdown"))?;
        }
        Ok(())
    }
}
