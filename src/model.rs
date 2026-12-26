//! Application-owned model contracts; no package-specific model inheritance.

use std::{error::Error, fmt, future::Future};

use crate::{InvalidTenantId, TenantId, TenantKey, TenantNamespace, TenantRegistry};

/// An application tenant record with its native primary key.
///
/// The implementation chooses the key field, including a non-default column.
/// Laravel Rust models and ordinary Rust structs can implement this contract.
/// A record without an explicit mapping is not accepted.
///
/// ```compile_fail
/// use rust_tenancy_lab::tenant_model_id;
/// struct Unmapped { key: String }
/// let _ = tenant_model_id(&Unmapped { key: "42".into() }, None);
/// ```
pub trait TenantModel {
    type Key: TenantKey + ?Sized;

    fn tenant_key(&self) -> &Self::Key;
}

/// The application owns domain records and their association to tenant keys.
/// This contract does not establish domain ownership or validate hostnames.
pub trait TenantDomain {
    type Key: TenantKey + ?Sized;

    fn domain(&self) -> &str;
    fn tenant_key(&self) -> &Self::Key;
}

/// Map a tenant record using the registry's trusted namespace configuration.
pub fn tenant_model_id<M: TenantModel + ?Sized>(
    model: &M,
    namespace: Option<&TenantNamespace>,
) -> Result<TenantId, InvalidTenantId> {
    map_key(model.tenant_key(), namespace)
}

/// Map a domain's associated key with the same policy as the tenant registry.
/// A matching identifier alone does not authorize domain-based resolution.
pub fn tenant_domain_id<D: TenantDomain + ?Sized>(
    domain: &D,
    namespace: Option<&TenantNamespace>,
) -> Result<TenantId, InvalidTenantId> {
    map_key(domain.tenant_key(), namespace)
}

fn map_key<K: TenantKey + ?Sized>(
    key: &K,
    namespace: Option<&TenantNamespace>,
) -> Result<TenantId, InvalidTenantId> {
    let id = TenantId::from_key(key)?;
    match namespace {
        Some(namespace) => id.with_namespace(namespace),
        None if id.namespace().is_none() => Ok(id),
        None => Err(InvalidTenantId),
    }
}

/// Application-owned central query adapter. The adapter must query the
/// selected tenant's key/namespace, not a display value or ambient connection.
/// Use the application's central native model/DB APIs for the actual query.
pub trait TenantModelSource: Sync {
    type Model: TenantModel;
    type Error;

    fn find_model(
        &self,
        id: &TenantId,
    ) -> impl Future<Output = Result<Option<Self::Model>, Self::Error>> + Send;
}

/// Bridge application models to the existing issuer-bound registry contract.
/// Put this adapter inside BoundRegistry (or ResolveTenant) at bootstrap.
pub struct ModelRegistry<S> {
    source: S,
    namespace: Option<TenantNamespace>,
}

impl<S: TenantModelSource> ModelRegistry<S> {
    pub fn new(source: S, namespace: Option<TenantNamespace>) -> Self {
        Self { source, namespace }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ModelRegistryError<E> {
    Backend(E),
    InvalidModel(InvalidTenantId),
}

impl<E> fmt::Display for ModelRegistryError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Backend(_) => formatter.write_str("tenant model query failed"),
            Self::InvalidModel(error) => error.fmt(formatter),
        }
    }
}

impl<E: Error + 'static> Error for ModelRegistryError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Backend(error) => Some(error),
            Self::InvalidModel(error) => Some(error),
        }
    }
}

impl<S: TenantModelSource> TenantRegistry for ModelRegistry<S> {
    type Error = ModelRegistryError<S::Error>;

    async fn find(&self, id: &TenantId) -> Result<Option<TenantId>, Self::Error> {
        if id.namespace() != self.namespace.as_ref() {
            return Ok(None);
        }
        let model = self
            .source
            .find_model(id)
            .await
            .map_err(ModelRegistryError::Backend)?;
        model
            .map(|record| tenant_model_id(&record, self.namespace.as_ref()))
            .transpose()
            .map_err(ModelRegistryError::InvalidModel)
    }
}
