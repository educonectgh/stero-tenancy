use std::time::{SystemTime, UNIX_EPOCH};

use laravel::str::Ulid;
use uuid::Builder;

use crate::{TenantId, persistent_registry::RegistryError};

/// Application-defined identity source. It supplies a candidate, not a grant;
/// uniqueness is enforced by the registry, not the generator.
pub trait TenantIdGenerator: Sync {
    fn generate(&self) -> Result<TenantId, RegistryError>;
}

/// Configurable built-in identity generators. Random text lengths are bounded
/// by the canonical identity contract. These IDs are not authentication secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinIdGenerator {
    Uuid,
    UuidV7,
    Ulid,
    /// Nonnegative signed 63-bit integer (including zero).
    RandomInteger,
    RandomString {
        length: usize,
    },
    RandomHex {
        bytes: usize,
    },
}

impl TenantIdGenerator for BuiltinIdGenerator {
    fn generate(&self) -> Result<TenantId, RegistryError> {
        let id = match *self {
            Self::Uuid => {
                TenantId::from_key(&Builder::from_random_bytes(random_bytes()?).into_uuid())
            }
            Self::UuidV7 => TenantId::from_key(
                &Builder::from_unix_timestamp_millis(timestamp_ms()?, &random_bytes()?).into_uuid(),
            ),
            Self::Ulid => {
                let entropy = u128::from_be_bytes(random_bytes()?);
                TenantId::from_key(&Ulid::from(ulid::Ulid::from_parts(
                    timestamp_ms()?,
                    entropy,
                )))
            }
            Self::RandomInteger => {
                let value = i64::from_be_bytes(random_bytes()?) & i64::MAX;
                TenantId::from_key(&value)
            }
            Self::RandomString { length } => {
                if !(1..=256).contains(&length) {
                    return Err(RegistryError::InvalidGenerator);
                }
                const ALPHABET: &[u8; 62] =
                    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
                let mut text = String::with_capacity(length);
                // Rejection sampling avoids modulo bias. Bound even the entropy
                // sampling loop; the registry independently bounds collisions.
                for _ in 0..16 {
                    let block: [u8; 256] = random_bytes()?;
                    for byte in block {
                        if byte < 248 {
                            text.push(char::from(ALPHABET[usize::from(byte % 62)]));
                            if text.len() == length {
                                return TenantId::from_key(&text)
                                    .map_err(|_| RegistryError::InvalidIdentity);
                            }
                        }
                    }
                }
                return Err(RegistryError::GenerationUnavailable);
            }
            Self::RandomHex { bytes } => {
                if !(1..=128).contains(&bytes) {
                    return Err(RegistryError::InvalidGenerator);
                }
                const HEX: &[u8; 16] = b"0123456789abcdef";
                let random: [u8; 128] = random_bytes()?;
                let mut text = String::with_capacity(2 * bytes);
                for byte in &random[..bytes] {
                    text.push(char::from(HEX[usize::from(byte >> 4)]));
                    text.push(char::from(HEX[usize::from(byte & 15)]));
                }
                TenantId::from_key(&text)
            }
        };
        id.map_err(|_| RegistryError::InvalidIdentity)
    }
}

fn random_bytes<const N: usize>() -> Result<[u8; N], RegistryError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| RegistryError::GenerationUnavailable)?;
    Ok(bytes)
}

fn timestamp_ms() -> Result<u64, RegistryError> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| RegistryError::GenerationUnavailable)?;
    let milliseconds =
        u64::try_from(duration.as_millis()).map_err(|_| RegistryError::GenerationUnavailable)?;
    // Both UUIDv7 and ULID encode their time in 48 bits.
    if milliseconds >= (1 << 48) {
        return Err(RegistryError::GenerationUnavailable);
    }
    Ok(milliseconds)
}

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub(super) fn new_registry_id() -> Result<String, RegistryError> {
    Ok(Builder::from_random_bytes(random_bytes()?)
        .into_uuid()
        .to_string())
}
