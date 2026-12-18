//! Opaque launcher labels; no domain structure or delivery policy lives here.

use crate::{Error, Result};

pub(crate) fn from_env() -> Result<Option<String>> {
    crate::UiLaunchFile::from_env()?
        .and_then(|launch| launch.context)
        .map(validate)
        .transpose()
}

pub(crate) fn validate(value: String) -> Result<String> {
    if value.is_empty() || value.chars().count() > 256 || value.chars().any(char::is_control) {
        return Err(Error::InvalidSessionContext);
    }
    Ok(value)
}
