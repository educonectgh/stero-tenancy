use std::{error::Error, fmt, str::FromStr};

/// An opaque, case-sensitive tenant identifier.
///
/// Empty identifiers, control characters, and leading or trailing whitespace
/// are rejected. Valid identifiers are preserved verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TenantId(String);

/// The supplied string cannot be used as a tenant identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidTenantId;

impl FromStr for TenantId {
    type Err = InvalidTenantId;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.is_empty() || value.trim() != value || value.chars().any(char::is_control) {
            return Err(InvalidTenantId);
        }

        Ok(Self(value.to_owned()))
    }
}

impl TenantId {
    /// Returns the original identifier string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for InvalidTenantId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid tenant identifier")
    }
}

impl Error for InvalidTenantId {}
