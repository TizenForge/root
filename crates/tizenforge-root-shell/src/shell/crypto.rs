use crate::shell::{Result, crypto_error};
use rand_core::{OsRng, RngCore};

pub(super) fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0u8; N];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|error| crypto_error(format!("random: {error}")))?;
    Ok(bytes)
}
