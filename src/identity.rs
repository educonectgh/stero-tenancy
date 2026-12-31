use std::{error::Error, fmt, str::FromStr};

use laravel::str::{Ulid, Uuid};

const MAX_KEY_BYTES: usize = 256;
const MAX_TAG_BYTES: usize = 64;

/// A stable application-defined namespace for tenant keys.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TenantNamespace(String);

impl FromStr for TenantNamespace {
    type Err = InvalidTenantId;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        validate_tag(value)?;
        Ok(Self(value.to_owned()))
    }
}

impl TenantNamespace {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Canonical key semantics, independent of Rust integer widths and model names.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TenantKeyKind {
    Text,
    SignedInteger,
    UnsignedInteger,
    Uuid,
    Ulid,
    Custom(String),
}

/// Canonical identity, not authorization. Equality includes the namespace,
/// key kind and canonical value. A display value alone is not an identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TenantId {
    namespace: Option<TenantNamespace>,
    kind: TenantKeyKind,
    value: String,
}

/// The supplied key, namespace or mapping is invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidTenantId;

/// Explicit mapping from a native model key to canonical tenant identity.
///
/// Application-defined implementations must be deterministic and injective
/// within their configured key kind and namespace. Never use a lossy hash,
/// display label, type name or mutable slug as the canonical key.
pub trait TenantKey {
    fn to_tenant_id(&self) -> Result<TenantId, InvalidTenantId>;
}

impl FromStr for TenantId {
    type Err = InvalidTenantId;

    /// Route/string parsing without an explicit policy always means text.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(TenantKeyKind::Text, value)
    }
}

impl TenantId {
    fn new(kind: TenantKeyKind, value: &str) -> Result<Self, InvalidTenantId> {
        if value.is_empty()
            || value.len() > MAX_KEY_BYTES
            || value.trim() != value
            || value.chars().any(char::is_control)
        {
            return Err(InvalidTenantId);
        }

        Ok(Self {
            namespace: None,
            kind,
            value: value.to_owned(),
        })
    }

    pub fn from_key<K: TenantKey + ?Sized>(key: &K) -> Result<Self, InvalidTenantId> {
        key.to_tenant_id()
    }

    /// Parse according to an explicit key type; accept only its canonical
    /// textual representation. E.g. an integer route rejects "01", "+1"
    /// and "-0". Applications can provide a different trusted resolver policy
    /// when alternate representations are deliberately supported.
    pub fn parse_key<K: TenantKey + FromStr>(value: &str) -> Result<Self, InvalidTenantId> {
        let key = value.parse::<K>().map_err(|_| InvalidTenantId)?;
        let id = Self::from_key(&key)?;
        if id.as_str() != value {
            return Err(InvalidTenantId);
        }
        Ok(id)
    }

    /// Register an application-specific key kind using a stable explicit tag.
    /// Built-in kinds and distinct custom tags never compare equal.
    pub fn custom(tag: &str, value: &str) -> Result<Self, InvalidTenantId> {
        validate_tag(tag)?;
        Self::new(TenantKeyKind::Custom(tag.to_owned()), value)
    }

    /// Bind a namespace without silently replacing an existing namespace.
    pub fn with_namespace(mut self, namespace: &TenantNamespace) -> Result<Self, InvalidTenantId> {
        if let Some(existing) = &self.namespace
            && existing != namespace
        {
            return Err(InvalidTenantId);
        }
        self.namespace = Some(namespace.clone());
        Ok(self)
    }

    pub fn namespace(&self) -> Option<&TenantNamespace> {
        self.namespace.as_ref()
    }

    pub fn key_kind(&self) -> &TenantKeyKind {
        &self.kind
    }

    /// The canonical key payload, retained for existing textual clients.
    /// Never use this alone for equality, authorization, resource names or
    /// storage keys: different kinds/namespaces can have the same payload.
    pub fn as_str(&self) -> &str {
        &self.value
    }

    /// A versioned, length-delimited representation of this local identity.
    /// Not a credential or an issuer/incarnation identifier.
    /// The experimental SQLite registry stores these bytes as its v1 BLOB key.
    /// A change to this format requires explicit migration.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        fn append(bytes: &mut Vec<u8>, value: &str) {
            bytes.extend_from_slice(&(value.len() as u32).to_be_bytes());
            bytes.extend_from_slice(value.as_bytes());
        }

        let mut bytes = vec![1];
        match &self.namespace {
            Some(namespace) => {
                bytes.push(1);
                append(&mut bytes, namespace.as_str());
            }
            None => bytes.push(0),
        }
        match &self.kind {
            TenantKeyKind::Text => bytes.push(1),
            TenantKeyKind::SignedInteger => bytes.push(2),
            TenantKeyKind::UnsignedInteger => bytes.push(3),
            TenantKeyKind::Uuid => bytes.push(4),
            TenantKeyKind::Ulid => bytes.push(5),
            TenantKeyKind::Custom(tag) => {
                bytes.push(6);
                append(&mut bytes, tag);
            }
        }
        append(&mut bytes, &self.value);
        bytes
    }
    /// Strictly decode the registry's versioned key. Reject unknown versions,
    /// noncanonical values, invalid lengths and any trailing data.
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    pub(crate) fn from_canonical_bytes(mut bytes: &[u8]) -> Result<Self, InvalidTenantId> {
        fn byte(bytes: &mut &[u8]) -> Result<u8, InvalidTenantId> {
            let (head, tail) = bytes.split_first().ok_or(InvalidTenantId)?;
            *bytes = tail;
            Ok(*head)
        }

        fn text<'a>(bytes: &mut &'a [u8], max: usize) -> Result<&'a str, InvalidTenantId> {
            let (length, remaining) = bytes.split_at_checked(4).ok_or(InvalidTenantId)?;
            let length =
                u32::from_be_bytes(length.try_into().map_err(|_| InvalidTenantId)?) as usize;
            if length == 0 || length > max {
                return Err(InvalidTenantId);
            }
            let (value, tail) = remaining.split_at_checked(length).ok_or(InvalidTenantId)?;
            *bytes = tail;
            std::str::from_utf8(value).map_err(|_| InvalidTenantId)
        }

        if byte(&mut bytes)? != 1 {
            return Err(InvalidTenantId);
        }
        let namespace = match byte(&mut bytes)? {
            0 => None,
            1 => Some(text(&mut bytes, MAX_TAG_BYTES)?.parse::<TenantNamespace>()?),
            _ => return Err(InvalidTenantId),
        };
        let kind = byte(&mut bytes)?;
        let tag = if kind == 6 {
            Some(text(&mut bytes, MAX_TAG_BYTES)?)
        } else {
            None
        };
        let value = text(&mut bytes, MAX_KEY_BYTES)?;
        if !bytes.is_empty() {
            return Err(InvalidTenantId);
        }
        let mut id = match kind {
            1 => value.parse()?,
            2 => Self::parse_key::<i128>(value)?,
            3 => Self::parse_key::<u128>(value)?,
            4 => Self::parse_key::<Uuid>(value)?,
            5 => Self::parse_key::<Ulid>(value)?,
            6 => Self::custom(tag.ok_or(InvalidTenantId)?, value)?,
            _ => return Err(InvalidTenantId),
        };
        id.namespace = namespace;
        Ok(id)
    }
}

fn validate_tag(value: &str) -> Result<(), InvalidTenantId> {
    let mut bytes = value.bytes();
    if value.len() > MAX_TAG_BYTES
        || !bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        || !bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(&byte)
        })
    {
        return Err(InvalidTenantId);
    }
    Ok(())
}

impl TenantKey for str {
    fn to_tenant_id(&self) -> Result<TenantId, InvalidTenantId> {
        self.parse()
    }
}

impl TenantKey for String {
    fn to_tenant_id(&self) -> Result<TenantId, InvalidTenantId> {
        self.as_str().to_tenant_id()
    }
}

macro_rules! integer_keys {
    ($kind:ident: $($key:ty),+) => {
        $(
            impl TenantKey for $key {
                fn to_tenant_id(&self) -> Result<TenantId, InvalidTenantId> {
                    TenantId::new(TenantKeyKind::$kind, &self.to_string())
                }
            }
        )+
    };
}

integer_keys!(SignedInteger: i8, i16, i32, i64, i128);
integer_keys!(UnsignedInteger: u8, u16, u32, u64, u128);

impl TenantKey for Uuid {
    fn to_tenant_id(&self) -> Result<TenantId, InvalidTenantId> {
        TenantId::new(TenantKeyKind::Uuid, &self.to_string())
    }
}

impl TenantKey for Ulid {
    fn to_tenant_id(&self) -> Result<TenantId, InvalidTenantId> {
        TenantId::new(TenantKeyKind::Ulid, &self.to_string())
    }
}

impl fmt::Display for InvalidTenantId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid tenant identifier")
    }
}

impl Error for InvalidTenantId {}

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_keys_round_trip_without_namespace_or_kind_collisions() {
        let mut encodings = std::collections::HashSet::new();
        let namespaces = [None, Some("district-a"), Some("district-b")];
        for value in 0..256_i64 {
            for key in [
                TenantId::from_key(value.to_string().as_str()).unwrap(),
                TenantId::from_key(&value).unwrap(),
                TenantId::from_key(&(value as u64)).unwrap(),
            ] {
                for namespace in namespaces {
                    let id = match namespace {
                        Some(name) => key.clone().with_namespace(&name.parse().unwrap()).unwrap(),
                        None => key.clone(),
                    };
                    let encoded = id.canonical_bytes();
                    assert_eq!(TenantId::from_canonical_bytes(&encoded), Ok(id));
                    for end in 0..encoded.len() {
                        assert_eq!(
                            TenantId::from_canonical_bytes(&encoded[..end]),
                            Err(InvalidTenantId)
                        );
                    }
                    assert!(encodings.insert(encoded));
                }
            }
        }
    }

    #[test]
    fn durable_decoder_refuses_noncanonical_and_malformed_keys() {
        let id = TenantId::from_key(&42_i64).unwrap();
        let encoded = id.canonical_bytes();
        assert_eq!(TenantId::from_canonical_bytes(&encoded), Ok(id));
        for end in 0..encoded.len() {
            let decoded = TenantId::from_canonical_bytes(&encoded[..end]);
            assert_eq!(decoded, Err(InvalidTenantId));
        }

        let mut unknown_version = encoded.clone();
        unknown_version[0] = 2;
        let mut unknown_kind = encoded.clone();
        unknown_kind[2] = 7;
        let mut trailing = encoded.clone();
        trailing.push(0);
        let mut invalid_utf8 = encoded.clone();
        *invalid_utf8.last_mut().unwrap() = 255;
        // Exact length-delimited but noncanonical numeric spelling.
        let numeric_alias = vec![1, 0, 2, 0, 0, 0, 3, b'0', b'4', b'2'];
        let invalid_keys = [
            unknown_version,
            unknown_kind,
            trailing,
            invalid_utf8,
            numeric_alias,
        ];
        for invalid in invalid_keys {
            let decoded = TenantId::from_canonical_bytes(&invalid);
            assert_eq!(decoded, Err(InvalidTenantId));
        }
    }
}
