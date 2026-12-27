use std::{collections::HashMap, path::PathBuf, sync::Arc};

use laravel::{
    config::database::{ConnectionConfig, Database, SqliteOptions},
    db::{self, DatabaseManager, Driver},
    str::Uuid,
};
use rust_tenancy_lab::{
    Authority, TenantId,
    database::{
        TenantDatabases,
        provisioning::{Capabilities, DatabaseProvisioning, Isolation, RegisteredProvisioning},
    },
    durable::{DurableAuthority, run_durable_tenant},
    persistent_registry::{
        DatabaseEventError, Recorded, RegistryRevision, SqliteRegistry, TenantMetadata,
    },
    run_central,
};

struct FileProvisioner {
    files: HashMap<TenantId, PathBuf>,
    failing: TenantId,
    complete: bool,
}

impl DatabaseProvisioning for FileProvisioner {
    fn validate(&self) -> laravel::Result<Capabilities> {
        Ok(Capabilities {
            driver: Driver::Sqlite,
            isolation: Isolation::Database,
            provision: true,
            delete: self.complete,
        })
    }

    async fn provision(&self, target: &RegistryRevision) -> laravel::Result<()> {
        let tenant = target.tenant_id();
        if tenant == &self.failing {
            return Err(std::io::Error::other("synthetic provisioning failure").into());
        }
        let path = self.files.get(tenant).unwrap();
        std::fs::File::create_new(path)?;
        let manager = DatabaseManager::new(&Database::default(), ".");
        let connection = manager.connect(ConnectionConfig::sqlite(
            SqliteOptions::new().filename(path),
        ))?;
        connection
            .query("CREATE TABLE records (id INTEGER PRIMARY KEY, marker TEXT NOT NULL)")
            .statement()
            .await?;
        connection
            .query("INSERT INTO records VALUES (1, ?)")
            .bind(tenant.as_str())
            .statement()
            .await?;
        connection.close().await;
        Ok(())
    }

    async fn delete(&self, target: &RegistryRevision) -> laravel::Result<()> {
        std::fs::remove_file(self.files.get(target.tenant_id()).unwrap())?;
        Ok(())
    }

    async fn catalog(
        &self,
        registry: Arc<SqliteRegistry>,
        tenants: &[TenantId],
    ) -> laravel::Result<TenantDatabases> {
        let targets = tenants
            .iter()
            .map(|tenant| {
                (
                    tenant.clone(),
                    tenant.as_str().to_owned(),
                    self.files[tenant].clone(),
                )
            })
            .collect::<Vec<_>>();
        TenantDatabases::sqlite_durable_writable(registry, targets).await
    }
}

#[derive(db::FromRow)]
struct Record {
    marker: String,
}

#[tokio::test]
async fn registered_manager_validates_configuration_and_fences_its_lifecycle() -> laravel::Result<()>
{
    let fixture = tempfile::tempdir()?;
    let issuer = Authority::new();
    let a = "school-a".parse::<TenantId>()?;
    let b = "school-b".parse::<TenantId>()?;
    let c = "school-c".parse::<TenantId>()?;
    let files = HashMap::from([
        (a.clone(), fixture.path().join("a.sqlite")),
        (b.clone(), fixture.path().join("b.sqlite")),
        (c.clone(), fixture.path().join("c.sqlite")),
    ]);
    for tenant in [&a, &b, &c] {
        issuer.activate(tenant)?;
    }
    let (registry, catalog) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(
                &issuer.verifier(),
                fixture.path().join("central.sqlite"),
            )
            .await?,
        );
        registry.install_database_events().await?;
        assert!(
            RegisteredProvisioning::new(
                registry.clone(),
                [a.clone()],
                FileProvisioner {
                    files: files.clone(),
                    failing: c.clone(),
                    complete: false
                },
            )
            .is_err()
        );
        let manager = RegisteredProvisioning::new(
            registry.clone(),
            files.keys().cloned(),
            FileProvisioner {
                files: files.clone(),
                failing: c.clone(),
                complete: true,
            },
        )?;
        let a_record = registry.create(&a, &TenantMetadata::default()).await?;
        let b_record = registry.create(&b, &TenantMetadata::default()).await?;
        let c_record = registry.create(&c, &TenantMetadata::default()).await?;
        assert!(
            manager
                .delete_retired(a_record.revision(), Uuid::from_u128(1))
                .await
                .is_err()
        );
        for (id, revision) in [(2, a_record.revision()), (3, b_record.revision())] {
            assert_eq!(
                manager.create(revision, Uuid::from_u128(id)).await?,
                Recorded::Completed(())
            );
        }
        assert!(
            manager
                .create(c_record.revision(), Uuid::from_u128(4))
                .await
                .is_err()
        );
        assert_eq!(
            manager
                .create(c_record.revision(), Uuid::from_u128(5))
                .await
                .unwrap_err()
                .downcast_ref(),
            Some(&DatabaseEventError::PendingReview),
        );
        let c_record = registry.retire(c_record.revision()).await?;
        assert!(
            manager
                .delete_retired(c_record.revision(), Uuid::from_u128(6))
                .await
                .is_err()
        );
        let a_record = registry.retire(a_record.revision()).await?;
        assert_eq!(
            manager
                .delete_retired(a_record.revision(), Uuid::from_u128(7))
                .await?,
            Recorded::Completed(())
        );
        assert!(!files[&a].exists());
        assert!(files[&b].exists());
        Ok::<_, laravel::Error>((registry, manager.catalog().await?))
    })
    .await??;

    let authority = DurableAuthority::new(issuer.clone(), registry)?;
    let grant = run_central(issuer.grant_central()?, async {
        Ok::<_, laravel::Error>(authority.authorize(authority.observe(&b).await?)?)
    })
    .await??;
    run_durable_tenant(grant, async {
        assert!(catalog.connection(a.as_str()).is_err());
        let own = catalog
            .current()?
            .find::<Record>("records", 1)
            .await?
            .unwrap();
        assert_eq!(own.marker, b.as_str());
        Ok(())
    })
    .await
}
