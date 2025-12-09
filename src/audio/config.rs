use anyhow::{Context, Result};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

/// Driver selection and opaque settings for one module.
#[derive(Debug, Clone, Deserialize)]
pub struct DriverConfig {
    pub driver_model: String,
    #[serde(default = "empty_settings")]
    pub settings: toml::Value,
}

fn empty_settings() -> toml::Value {
    toml::Value::Table(Default::default())
}

/// Top-level audio config for all microphones and speakers.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AudioConfig {
    #[serde(default)]
    pub mod_microphone: HashMap<String, DriverConfig>,
    #[serde(default)]
    pub mod_speaker: HashMap<String, DriverConfig>,
}

impl AudioConfig {
    /// Load a TOML config from the given path.
    pub fn load_from(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let content = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&content).with_context(|| format!("parsing {}", path.display()))
    }
}

/// Resolve a default config path from assets/configs under the project root.
///
/// If `name` is provided, use `<assets>/configs/{name}.toml`; otherwise pick
/// `audio.toml` if present, or fall back to the first `*.toml` found.
pub fn default_config_path(root: impl AsRef<Path>, name: Option<&str>) -> Result<PathBuf> {
    let root = root.as_ref();
    let assets = root.join("assets").join("configs");
    let name = name.map(|s| format!("{s}.toml"));
    if let Some(name) = name {
        let candidate = assets.join(name);
        return Ok(candidate);
    }
    let audio_path = assets.join("audio.toml");
    if audio_path.exists() {
        return Ok(audio_path);
    }
    let mut entries = fs::read_dir(&assets).with_context(|| format!("reading {}", assets.display()))?;
    if let Some(entry) = entries.next() {
        return Ok(entry?.path());
    }
    anyhow::bail!("no config found under {}", assets.display())
}
