//! Host-owned database and identity configuration. This is policy, not authority.

use crate::{
    InvalidTenantId, ModelRegistry, ModelRegistryError, TenantDomain, TenantId, TenantKeyKind,
    TenantModel, TenantModelSource, TenantNamespace, TenantRegistry,
    persistent_registry::{
        BuiltinIdGenerator, CentralRegistry, RegistryError, RegistryRecord, TENANT_ID_LENGTH,
        TenantIdGenerator, TenantMetadata,
    },
    tenant_domain_id, tenant_model_id,
};
use laravel::{
    config::database::{ConnectionConfig, Source},
    db::Driver,
    str::{Ulid, Uuid},
};
use std::{any::TypeId, sync::Arc};

/// Tenant database engine, independent of the central registry's storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseAdapter {
    Sqlite,
    Postgres,
    MySql,
    MariaDb,
}

impl DatabaseAdapter {
    pub fn driver(self) -> Driver {
        match self {
            Self::Sqlite => Driver::Sqlite,
            Self::Postgres => Driver::Postgres,
            Self::MySql => Driver::MySql,
            Self::MariaDb => Driver::MariaDb,
        }
    }

    pub fn is_available(self) -> bool {
        match self {
            Self::Sqlite => cfg!(feature = "sqlite"),
            Self::Postgres => cfg!(feature = "postgres"),
            Self::MySql | Self::MariaDb => cfg!(feature = "mysql"),
        }
    }

    pub(super) fn from_source(source: &Source) -> Option<Self> {
        match source {
            #[cfg(feature = "sqlite")]
            Source::Sqlite(_) => Some(Self::Sqlite),
            #[cfg(feature = "postgres")]
            Source::Postgres(_) => Some(Self::Postgres),
            #[cfg(feature = "mysql")]
            Source::MySql(_) => Some(Self::MySql),
            #[cfg(feature = "mysql")]
            Source::MariaDb(_) => Some(Self::MariaDb),
            _ => None,
        }
    }

    /// Require a typed Laravel connection with exactly the selected engine.
    /// URLs are deliberately not inferred or accepted as adapter selection.
    pub fn validate_connection(self, connection: &ConnectionConfig) -> laravel::Result<()> {
        let adapter = Self::from_source(&connection.source).ok_or_else(invalid_profile)?;
        if !self.is_available() || adapter != self {
            return Err(invalid_profile());
        }
        Ok(())
    }
}

/// Existing or application-assigned keys, built-in generation, or a trusted
/// application generator. Generation never runs during tenant lookup.
#[derive(Clone)]
pub enum IdGeneration {
    ModelAssigned,
    Builtin(BuiltinIdGenerator),
    Custom(Arc<dyn TenantIdGenerator + Send + Sync>),
}

/// Laravel configuration section. Default is deliberately unselected: the
/// installer cannot invent application models or choose a database engine.
#[derive(Clone, Default)]
pub struct TenancyProfile(Option<Selection>);

#[derive(Clone)]
struct Selection {
    adapter: DatabaseAdapter,
    tenant_model: TypeId,
    domain_model: TypeId,
    kind: TenantKeyKind,
    namespace: Option<TenantNamespace>,
    generation: IdGeneration,
}

impl TenancyProfile {
    pub fn new<M: TenantModel + 'static, D: TenantDomain + 'static>(
        adapter: DatabaseAdapter,
        kind: TenantKeyKind,
        generation: IdGeneration,
    ) -> Self {
        Self(Some(Selection {
            adapter,
            tenant_model: TypeId::of::<M>(),
            domain_model: TypeId::of::<D>(),
            kind,
            namespace: None,
            generation,
        }))
    }

    #[must_use]
    pub fn with_namespace(mut self, namespace: TenantNamespace) -> Self {
        if let Some(selection) = &mut self.0 {
            selection.namespace = Some(namespace);
        }
        self
    }

    pub fn database_adapter(&self) -> laravel::Result<DatabaseAdapter> {
        let selected = self.selection().map_err(|_| invalid_profile())?;
        if !selected.adapter.is_available() {
            return Err(invalid_profile());
        }
        Ok(selected.adapter)
    }

    pub fn require_driver(&self, driver: Driver) -> laravel::Result<()> {
        if self.database_adapter()?.driver() != driver {
            return Err(invalid_profile());
        }
        Ok(())
    }

    fn selection(&self) -> Result<&Selection, InvalidTenantId> {
        let selection = self.0.as_ref().ok_or(InvalidTenantId)?;
        if let TenantKeyKind::Custom(tag) = &selection.kind {
            TenantId::custom(tag, "validation")?;
        }
        if let IdGeneration::Builtin(generator) = &selection.generation {
            let kind = match generator {
                BuiltinIdGenerator::Uuid | BuiltinIdGenerator::UuidV7
                    if selection.kind == TenantKeyKind::Uuid =>
                {
                    TenantKeyKind::Uuid
                }
                BuiltinIdGenerator::Ulid if selection.kind == TenantKeyKind::Ulid => {
                    TenantKeyKind::Ulid
                }
                BuiltinIdGenerator::Uuid
                | BuiltinIdGenerator::UuidV7
                | BuiltinIdGenerator::Ulid => TenantKeyKind::Text,
                BuiltinIdGenerator::RandomString { length }
                    if (1..=TENANT_ID_LENGTH).contains(length) =>
                {
                    TenantKeyKind::Text
                }
                BuiltinIdGenerator::RandomHex { bytes }
                    if (1..=TENANT_ID_LENGTH / 2).contains(bytes) =>
                {
                    TenantKeyKind::Text
                }
                _ => return Err(InvalidTenantId),
            };
            if kind != selection.kind {
                return Err(InvalidTenantId);
            }
        }
        Ok(selection)
    }

    pub(super) fn checked_id(&self, id: TenantId) -> Result<TenantId, InvalidTenantId> {
        let selection = self.selection()?;
        if id.key_kind() != &selection.kind || id.namespace() != selection.namespace.as_ref() {
            return Err(InvalidTenantId);
        }
        Ok(id)
    }

    pub fn tenant_id<M: TenantModel + 'static>(
        &self,
        model: &M,
    ) -> Result<TenantId, InvalidTenantId> {
        let selection = self.selection()?;
        if TypeId::of::<M>() != selection.tenant_model {
            return Err(InvalidTenantId);
        }
        self.checked_id(tenant_model_id(model, selection.namespace.as_ref())?)
    }

    pub fn domain_id<D: TenantDomain + 'static>(
        &self,
        model: &D,
    ) -> Result<TenantId, InvalidTenantId> {
        let selection = self.selection()?;
        if TypeId::of::<D>() != selection.domain_model {
            return Err(InvalidTenantId);
        }
        self.checked_id(tenant_domain_id(model, selection.namespace.as_ref())?)
    }

    /// Parse canonical keys in trusted static CLI bindings. Never infer key
    /// kinds from their spelling or accept display aliases.
    pub fn parse_id(&self, value: &str) -> Result<TenantId, InvalidTenantId> {
        let selection = self.selection()?;
        let id = match &selection.kind {
            TenantKeyKind::Text => value.parse(),
            TenantKeyKind::SignedInteger => TenantId::parse_key::<i128>(value),
            TenantKeyKind::UnsignedInteger => TenantId::parse_key::<u128>(value),
            TenantKeyKind::Uuid => TenantId::parse_key::<Uuid>(value),
            TenantKeyKind::Ulid => TenantId::parse_key::<Ulid>(value),
            TenantKeyKind::Custom(tag) => TenantId::custom(tag, value),
        }?;
        self.checked_id(match &selection.namespace {
            Some(namespace) => id.with_namespace(namespace)?,
            None => id,
        })
    }

    /// Validate the selected model type before wiring an application-owned
    /// central query source. Bind the result to an authority as usual.
    pub fn model_registry<S: TenantModelSource>(
        &self,
        source: S,
    ) -> Result<ConfiguredModelRegistry<S>, InvalidTenantId>
    where
        S::Model: 'static,
    {
        let selection = self.selection()?;
        if TypeId::of::<S::Model>() != selection.tenant_model {
            return Err(InvalidTenantId);
        }
        Ok(ConfiguredModelRegistry {
            inner: ModelRegistry::new(source, selection.namespace.clone()),
            profile: self.clone(),
        })
    }

    /// Allocate through the existing central-authorized registry, preserving
    /// collision handling. Model-assigned IDs must use explicit creation.
    /// Run inside an authorized central operation. Creating an identity
    /// grants no membership and provisions no database.
    ///
    /// ```
    /// use stero_tenancy::{TenancyConfig, persistent_registry::{
    ///     CentralRegistry, RegistryRecord, TenantMetadata,
    /// }};
    ///
    /// async fn create(config: &TenancyConfig, tenants: &impl CentralRegistry)
    ///     -> laravel::Result<RegistryRecord>
    /// {
    ///     config.identity.create_generated(tenants, &TenantMetadata::default(), 3).await
    /// }
    ///
    /// async fn update(tenants: &impl CentralRegistry, tenant: &RegistryRecord, data: &TenantMetadata)
    ///     -> laravel::Result<RegistryRecord>
    /// {
    ///     tenants.replace_metadata(tenant.revision(), data).await
    /// }
    /// ```
    pub async fn create_generated<R: CentralRegistry>(
        &self,
        registry: &R,
        metadata: &TenantMetadata,
        max_attempts: u8,
    ) -> laravel::Result<RegistryRecord> {
        let selection = self
            .selection()
            .map_err(|_| RegistryError::InvalidGenerator)?;
        registry
            .create_generated(
                &CheckedGenerator(selection),
                selection.namespace.as_ref(),
                metadata,
                max_attempts,
            )
            .await
    }
}

struct CheckedGenerator<'a>(&'a Selection);

impl TenantIdGenerator for CheckedGenerator<'_> {
    fn generate(&self) -> Result<TenantId, RegistryError> {
        let id = match &self.0.generation {
            IdGeneration::ModelAssigned => return Err(RegistryError::InvalidGenerator),
            IdGeneration::Builtin(generator) => {
                let id = generator.generate()?;
                // Existing typed profiles keep their original canonical registry identities.
                match self.0.kind {
                    TenantKeyKind::Uuid => TenantId::parse_key::<Uuid>(id.as_str())
                        .map_err(|_| RegistryError::InvalidIdentity)?,
                    TenantKeyKind::Ulid => TenantId::parse_key::<Ulid>(id.as_str())
                        .map_err(|_| RegistryError::InvalidIdentity)?,
                    _ => id,
                }
            }
            IdGeneration::Custom(generator) => generator.generate()?,
        };
        if id.key_kind() != &self.0.kind
            || id.namespace().is_some()
            || (self.0.kind == TenantKeyKind::Text
                && id.as_str().chars().count() > TENANT_ID_LENGTH)
        {
            return Err(RegistryError::InvalidIdentity);
        }
        Ok(id)
    }
}

/// A model registry restricted to the configured identity kind and namespace.
pub struct ConfiguredModelRegistry<S> {
    inner: ModelRegistry<S>,
    profile: TenancyProfile,
}

impl<S: TenantModelSource> TenantRegistry for ConfiguredModelRegistry<S> {
    type Error = ModelRegistryError<S::Error>;

    async fn find(&self, id: &TenantId) -> Result<Option<TenantId>, Self::Error> {
        if self.profile.checked_id(id.clone()).is_err() {
            return Ok(None);
        }
        self.inner
            .find(id)
            .await?
            .map(|id| self.profile.checked_id(id))
            .transpose()
            .map_err(ModelRegistryError::InvalidModel)
    }
}

fn invalid_profile() -> laravel::Error {
    std::io::Error::other(
        "tenancy profile is unselected, invalid, or uses an unavailable/mismatched database adapter",
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct School(i64);
    struct Domain(i64);
    struct OtherSchool(i64);

    impl TenantModel for School {
        type Key = i64;
        fn tenant_key(&self) -> &i64 {
            &self.0
        }
    }

    impl TenantModel for OtherSchool {
        type Key = i64;
        fn tenant_key(&self) -> &i64 {
            &self.0
        }
    }

    impl TenantDomain for Domain {
        type Key = i64;
        fn domain(&self) -> &str {
            "school.example.test"
        }
        fn tenant_key(&self) -> &i64 {
            &self.0
        }
    }

    fn profile(kind: TenantKeyKind, generation: IdGeneration) -> TenancyProfile {
        TenancyProfile::new::<School, Domain>(DatabaseAdapter::Sqlite, kind, generation)
    }

    #[test]
    fn selects_actual_model_types_and_canonical_namespace() {
        let profile = profile(TenantKeyKind::SignedInteger, IdGeneration::ModelAssigned)
            .with_namespace("schools".parse().unwrap());
        let id = profile.tenant_id(&School(42)).unwrap();
        assert_eq!(profile.domain_id(&Domain(42)), Ok(id.clone()));
        assert_eq!(profile.parse_id("42"), Ok(id));
        assert!(profile.parse_id("042").is_err());
        assert!(profile.tenant_id(&OtherSchool(42)).is_err());
        assert!(profile.domain_id(&Domain(43)).unwrap() != profile.tenant_id(&School(42)).unwrap());
        assert!(TenancyProfile::default().database_adapter().is_err());
    }

    #[test]
    fn validates_builtin_and_custom_generators_without_changing_identity_kind() {
        use BuiltinIdGenerator::*;
        for (generator, kind) in [
            (Uuid, TenantKeyKind::Uuid),
            (UuidV7, TenantKeyKind::Uuid),
            (Ulid, TenantKeyKind::Ulid),
            (Uuid, TenantKeyKind::Text),
            (UuidV7, TenantKeyKind::Text),
            (Ulid, TenantKeyKind::Text),
            (RandomString { length: 16 }, TenantKeyKind::Text),
            (RandomHex { bytes: 16 }, TenantKeyKind::Text),
        ] {
            let profile = profile(kind.clone(), IdGeneration::Builtin(generator));
            let id = CheckedGenerator(profile.selection().unwrap())
                .generate()
                .unwrap();
            assert_eq!(id.key_kind(), &kind);
            assert_eq!(profile.parse_id(id.as_str()), Ok(id));
        }
        assert!(
            profile(TenantKeyKind::SignedInteger, IdGeneration::Builtin(Uuid))
                .selection()
                .is_err()
        );
        assert!(
            profile(
                TenantKeyKind::Text,
                IdGeneration::Builtin(RandomString { length: 0 })
            )
            .selection()
            .is_err()
        );
        let manual = profile(TenantKeyKind::SignedInteger, IdGeneration::ModelAssigned);
        assert_eq!(
            CheckedGenerator(manual.selection().unwrap()).generate(),
            Err(RegistryError::InvalidGenerator)
        );

        struct Fixed;
        impl TenantIdGenerator for Fixed {
            fn generate(&self) -> Result<TenantId, RegistryError> {
                Ok(TenantId::from_key(&42_i64).unwrap())
            }
        }
        let custom = IdGeneration::Custom(Arc::new(Fixed));
        let valid = profile(TenantKeyKind::SignedInteger, custom.clone());
        assert_eq!(
            CheckedGenerator(valid.selection().unwrap()).generate(),
            valid
                .parse_id("42")
                .map_err(|_| RegistryError::InvalidIdentity)
        );
        let invalid = profile(TenantKeyKind::Text, custom);
        assert_eq!(
            CheckedGenerator(invalid.selection().unwrap()).generate(),
            Err(RegistryError::InvalidIdentity)
        );
    }

    #[test]
    fn selects_only_compiled_typed_engines() {
        assert_eq!(
            DatabaseAdapter::Sqlite.is_available(),
            cfg!(feature = "sqlite")
        );
        assert_eq!(
            DatabaseAdapter::Postgres.is_available(),
            cfg!(feature = "postgres")
        );
        assert_eq!(
            DatabaseAdapter::MySql.is_available(),
            cfg!(feature = "mysql")
        );
        assert_eq!(
            DatabaseAdapter::MariaDb.is_available(),
            cfg!(feature = "mysql")
        );

        #[cfg(feature = "sqlite")]
        let sqlite = {
            let connection =
                ConnectionConfig::sqlite(laravel::config::database::SqliteOptions::new());
            assert_eq!(
                DatabaseAdapter::from_source(&connection.source),
                Some(DatabaseAdapter::Sqlite)
            );
            connection
        };
        let raw_url = ConnectionConfig::new("postgres://unused/fixture");
        assert_eq!(DatabaseAdapter::from_source(&raw_url.source), None);
        for adapter in [
            DatabaseAdapter::Sqlite,
            DatabaseAdapter::Postgres,
            DatabaseAdapter::MySql,
            DatabaseAdapter::MariaDb,
        ] {
            let configured = TenancyProfile::new::<School, Domain>(
                adapter,
                TenantKeyKind::SignedInteger,
                IdGeneration::ModelAssigned,
            );
            assert_eq!(
                configured.database_adapter().is_ok(),
                adapter.is_available()
            );
            #[cfg(feature = "sqlite")]
            assert_eq!(
                adapter.validate_connection(&sqlite).is_ok(),
                adapter == DatabaseAdapter::Sqlite
            );
            assert!(adapter.validate_connection(&raw_url).is_err());
        }
        #[cfg(feature = "postgres")]
        {
            use laravel::config::database::PostgresOptions;
            let connection = ConnectionConfig::postgres(PostgresOptions::new());
            assert_eq!(
                DatabaseAdapter::from_source(&connection.source),
                Some(DatabaseAdapter::Postgres)
            );
            assert!(
                DatabaseAdapter::Postgres
                    .validate_connection(&connection)
                    .is_ok()
            );
            assert!(
                DatabaseAdapter::Sqlite
                    .validate_connection(&connection)
                    .is_err()
            );
        }
        #[cfg(feature = "mysql")]
        {
            use laravel::config::database::MySqlOptions;
            let mysql = ConnectionConfig::mysql(MySqlOptions::new());
            let maria = ConnectionConfig::mariadb(MySqlOptions::new());
            assert_eq!(
                DatabaseAdapter::from_source(&mysql.source),
                Some(DatabaseAdapter::MySql)
            );
            assert_eq!(
                DatabaseAdapter::from_source(&maria.source),
                Some(DatabaseAdapter::MariaDb)
            );
            assert!(DatabaseAdapter::MySql.validate_connection(&mysql).is_ok());
            assert!(DatabaseAdapter::MariaDb.validate_connection(&maria).is_ok());
            assert!(DatabaseAdapter::MySql.validate_connection(&maria).is_err());
            assert!(
                DatabaseAdapter::MariaDb
                    .validate_connection(&mysql)
                    .is_err()
            );
        }
    }
}
