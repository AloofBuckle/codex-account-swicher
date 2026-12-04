use atomic_write_file::AtomicWriteFile;
use cas_core::chat::SpeedMode;
use serde::{Deserialize, Serialize};
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

#[derive(Default, Deserialize, Serialize)]
pub struct ModelPreferences {
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default)]
    pub service_tier: SpeedMode,
}

impl ModelPreferences {
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(contents) => toml::from_str(&contents)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(
        path: &Path,
        model: &str,
        effort: Option<&str>,
        summary: Option<&str>,
        speed: SpeedMode,
    ) -> io::Result<()> {
        let preferences = Self {
            model: Some(model.into()),
            effort: effort.map(str::to_owned),
            summary: summary.map(str::to_owned),
            service_tier: speed,
        };
        let contents = toml::to_string_pretty(&preferences).map_err(io::Error::other)?;
        let mut options = AtomicWriteFile::options();
        options.mode(0o600);
        let mut file = options.open(path)?;
        file.write_all(contents.as_bytes())?;
        file.commit()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_preferences_default_to_standard_and_speed_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "model = 'fixture'\neffort = 'high'\n").unwrap();
        assert_eq!(
            ModelPreferences::load(&path).unwrap().service_tier,
            SpeedMode::Standard
        );
        for speed in SpeedMode::ALL {
            ModelPreferences::save(&path, "fixture", Some("high"), None, speed).unwrap();
            let saved = ModelPreferences::load(&path).unwrap();
            assert_eq!(saved.service_tier, speed);
            assert_eq!(saved.effort.as_deref(), Some("high"));
        }
        fs::write(&path, "service_tier = 'priority'\n").unwrap();
        assert_eq!(
            ModelPreferences::load(&path).unwrap().service_tier,
            SpeedMode::Fast
        );
    }
}
