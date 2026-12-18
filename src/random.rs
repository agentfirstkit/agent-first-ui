//! Credential-grade randomness from the operating system.

use crate::{Error, Result};

/// `N` bytes from the operating system's secure random source.
pub(crate) fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes)
        .map_err(|error| Error::Random(std::io::Error::other(error.to_string())))?;
    Ok(bytes)
}

/// `N` secure random bytes, as `2 * N` lowercase hex characters.
pub(crate) fn random_hex<const N: usize>() -> Result<String> {
    Ok(hex::encode(random_bytes::<N>()?))
}
