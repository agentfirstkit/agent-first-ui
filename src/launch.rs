//! Startup data supplied by the process that launches a UI Provider.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, Result};

/// Path to the launcher's AFUI startup file.
pub const LAUNCH_FILE_ENV: &str = "AFUI_LAUNCH_FILE";

const MAX_LAUNCH_BYTES: u64 = 64 * 1024;
const MAX_RESTORE_BYTES: u64 = 32 * 1024 * 1024;

/// Required transport for hosted delivery. Relative paths are resolved by
/// the process reading the launch file, before passing it to children.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiHostedTransport {
    Unix { directory_path: PathBuf },
}

/// The registry, context, and configuration selected by the launcher.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct UiLaunchFile {
    /// A host that consumes provider messages over the private transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_host: Option<crate::provider::Host>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosted_transport: Option<UiHostedTransport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions_directory_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_directory_path: Option<PathBuf>,
    /// A private, single-use file for a relaunched process. The process
    /// consumes it and keeps the restore data through its startup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_file_path: Option<PathBuf>,
}

/// The previous session's identity and its Provider-defined restore state.
#[derive(Clone, Deserialize, Serialize)]
pub struct UiRestoreFile {
    pub from_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Value>,
}

/// Owns a private startup file for as long as a launcher needs its children to read it.
#[cfg(feature = "web")]
pub struct UiLaunchFileHandle(tempfile::NamedTempFile);

#[cfg(feature = "web")]
impl UiLaunchFileHandle {
    #[must_use]
    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

impl UiLaunchFile {
    /// Give children the current session registry and context, without passing on
    /// a restore claim that belongs to the process being relaunched.
    #[cfg(feature = "web")]
    pub fn for_session_children() -> Result<Self> {
        let mut file = Self::from_env()?.unwrap_or_default();
        let root = file
            .config_directory_path
            .take()
            .map_or_else(crate::pack::default_afui_root, Ok)?;
        let sessions = file
            .sessions_directory_path
            .take()
            .unwrap_or_else(|| root.join("sessions"));
        file.sessions_directory_path = Some(std::path::absolute(sessions)?);
        file.config_directory_path = Some(std::path::absolute(root)?);
        file.context = file.context.map(crate::context::validate).transpose()?;
        file.restore_file_path = None;
        Ok(file)
    }

    /// Write an owner-private file that is removed when the handle is dropped.
    #[cfg(feature = "web")]
    pub fn write_temporary(&self) -> Result<UiLaunchFileHandle> {
        let file = tempfile::Builder::new()
            .prefix("afui-launch-")
            .tempfile()
            .map_err(Error::Io)?;
        serde_json::to_writer(file.as_file(), self).map_err(|error| {
            Error::LaunchFileInvalid(io::Error::new(io::ErrorKind::InvalidData, error))
        })?;
        Ok(UiLaunchFileHandle(file))
    }

    /// Read startup data when this process was launched with a file.
    pub fn from_env() -> Result<Option<Self>> {
        std::env::var_os(LAUNCH_FILE_ENV)
            .map(|path| Self::read(Path::new(&path)))
            .transpose()
    }

    /// Resolve paths relative to the launch file when given as relative paths.
    pub fn read(path: &Path) -> Result<Self> {
        let path = std::path::absolute(path).map_err(Error::LaunchFileInvalid)?;
        let mut launch: Self =
            read_json(&path, MAX_LAUNCH_BYTES).map_err(Error::LaunchFileInvalid)?;
        let parent = path.parent().unwrap_or(&path);
        for field in [
            &mut launch.sessions_directory_path,
            &mut launch.config_directory_path,
            &mut launch.restore_file_path,
        ] {
            if let Some(value) = field
                && value.is_relative()
            {
                *value = parent.join(&*value);
            }
        }
        if let Some(UiHostedTransport::Unix { directory_path }) = &mut launch.hosted_transport {
            if directory_path.as_os_str().is_empty()
                || (launch.provider_host.is_none() && launch.sessions_directory_path.is_none())
            {
                return Err(Error::LaunchFileInvalid(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "hosted Unix delivery needs a registry and socket directory",
                )));
            }
            if directory_path.is_relative() {
                *directory_path = parent.join(&*directory_path);
            }
        }
        if let Some(host) = &launch.provider_host {
            if launch.hosted_transport.is_none() {
                return Err(Error::TransportUnsupported);
            }
            host.registration(
                launch
                    .context
                    .as_deref()
                    .ok_or(Error::InvalidSessionContext)?,
            )?;
        }
        Ok(launch)
    }
}

fn read_json<T: DeserializeOwned>(path: &Path, max: u64) -> io::Result<T> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the startup file must be a regular file",
        ));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(max + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the startup file is too large",
        ));
    }
    serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub(crate) fn restore() -> Option<&'static UiRestoreFile> {
    static RESTORE: OnceLock<(PathBuf, Option<UiRestoreFile>)> = OnceLock::new();
    let launch = UiLaunchFile::from_env().ok()??;
    let path = launch.restore_file_path?;
    let (claimed_path, restore) = RESTORE.get_or_init(|| (path.clone(), claim_restore(&path)));
    (claimed_path == &path)
        .then_some(restore.as_ref())
        .flatten()
}

/// The previous session identified by this process's launcher.
#[cfg(feature = "web")]
pub(crate) fn restored_from_session_id() -> Option<String> {
    restore().map(|restore| restore.from_session_id.clone())
}

impl UiRestoreFile {
    /// Claim the restored state passed to this process by its launcher.
    pub fn take_from_launch() -> Option<Self> {
        restore().cloned()
    }
}

fn claim_restore(path: &Path) -> Option<UiRestoreFile> {
    let restore = read_json(path, MAX_RESTORE_BYTES).ok()?;
    // Several children may inherit the same launch file. Only one removal can
    // succeed, and later reads in the winning process use its in-memory copy.
    fs::remove_file(path).ok()?;
    Some(restore)
}

#[cfg(test)]
pub(crate) struct TestLaunchConfig(Option<std::ffi::OsString>);

#[cfg(test)]
impl TestLaunchConfig {
    /// The caller holds ENV_LOCK for the lifetime of this override.
    pub(crate) unsafe fn set(root: &Path) -> Self {
        fs::create_dir_all(root).unwrap();
        let path = root.join("test-launch.json");
        fs::write(
            &path,
            serde_json::to_vec(&UiLaunchFile {
                config_directory_path: Some(std::path::absolute(root).unwrap()),
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
        let previous = std::env::var_os(LAUNCH_FILE_ENV);
        // SAFETY: the caller serializes configuration environment access.
        unsafe { std::env::set_var(LAUNCH_FILE_ENV, path) };
        Self(previous)
    }
}

#[cfg(test)]
impl Drop for TestLaunchConfig {
    fn drop(&mut self) {
        // SAFETY: the test still holds ENV_LOCK while restoring the environment.
        unsafe {
            if let Some(previous) = &self.0 {
                std::env::set_var(LAUNCH_FILE_ENV, previous);
            } else {
                std::env::remove_var(LAUNCH_FILE_ENV);
            }
        }
    }
}

#[cfg(feature = "web")]
impl UiHostedTransport {
    pub(crate) fn check(&self) -> Result<()> {
        #[cfg(unix)]
        match self {
            Self::Unix { directory_path } => {
                crate::transport::PrivateUnixListener::check_directory(directory_path)
            }
        }
        #[cfg(not(unix))]
        Err(Error::TransportUnsupported)
    }
}
