//! Offline configuration shared by independent delivery adapters.
use std::fs;
use std::io::Read;
use std::path::PathBuf;

use std::time::Duration;

use serde::Deserialize;

use crate::{Error, Result, global_afui_root};

const DEFAULT_GRACE_PERIOD: Duration = Duration::from_mins(5);

/// Global settings for browser windows and remote pages.
pub(crate) const CONFIG_FILE: &str = "config.json";
pub(crate) const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub attention: AttentionConfig,
    pub browser_binary_path: Option<PathBuf>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AttentionConfig {
    pub idle_timeout_s: u64,
    pub grace_period_s: u64,
}

impl Default for AttentionConfig {
    fn default() -> Self {
        Self {
            idle_timeout_s: 0,
            grace_period_s: DEFAULT_GRACE_PERIOD.as_secs(),
        }
    }
}

impl Config {
    /// Load the bounded local settings without creating any delivery resources.
    pub fn load_global() -> Result<Self> {
        let path = global_afui_root()?.join(CONFIG_FILE);
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC);
        }
        let file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A dangling config symlink is an invalid configured source,
                // not an absent configuration.
                match fs::symlink_metadata(&path) {
                    Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => {
                        return Ok(Config::default());
                    }
                    _ => return Err(Error::Io(error)),
                }
            }
            Err(error) => return Err(Error::Io(error)),
        };
        let metadata = file.metadata().map_err(Error::Io)?;
        if !metadata.is_file() {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "AFUI config.json must be a regular file",
            )));
        }
        let too_large = || {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "AFUI config.json exceeds the 1 MiB size limit",
            ))
        };
        if metadata.len() > MAX_CONFIG_BYTES {
            return Err(too_large());
        }
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(Error::Io)?;
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return Err(too_large());
        }
        #[cfg(feature = "template")]
        return crate::schema::decode_local(&bytes, crate::schema::CONFIG_ID).map_err(|error| {
            let (source, findings) = match error {
                crate::schema::LocalDecodeError::Json(source) => (Some(source), Vec::new()),
                crate::schema::LocalDecodeError::Findings(findings) => {
                    (None, findings.into_iter().map(Into::into).collect())
                }
            };
            Error::AttentionConfigInvalid {
                path,
                source,
                findings,
            }
        });
        #[cfg(not(feature = "template"))]
        serde_json::from_slice(&bytes).map_err(|source| Error::AttentionConfigInvalid {
            path,
            source: Some(source),
            findings: Vec::new(),
        })
    }
}
