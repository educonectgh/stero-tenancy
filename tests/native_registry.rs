#![cfg(feature = "sqlite")]

#[path = "support/native_writer.rs"]
mod fixture;
use laravel::{
    config::database::{ConnectionConfig, Database, SqliteOptions},
    db::{Connection, DatabaseManager, Driver},
};
use stero_tenancy::persistent_registry::native::NativeProtection;
use stero_tenancy::{
    Authority, TenantId, TenantRegistry,
    persistent_registry::{RegistryError, TenantIdGenerator, TenantMetadata, native::StoreFormat},
    run_central, run_tenant,
};

#[path = "../templates/central_domains.rs"]
mod application_domains;
#[path = "../templates/central_tenants.rs"]
mod application_tenants;
#[path = "../templates/create_domains.rs"]
mod domains;
#[path = "support/registry_contract.rs"]
mod registry_contract;
#[path = "../templates/create_tenants.rs"]
mod tenants;

fn private_sqlite(path: std::path::PathBuf) -> laravel::Result<ConnectionConfig> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    std::fs::set_permissions(
        path.parent().unwrap(),
        std::fs::Permissions::from_mode(0o700),
    )?;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    Ok(ConnectionConfig::sqlite(
        SqliteOptions::new().filename(path),
    ))
}

fn connect(config: ConnectionConfig) -> laravel::Result<Connection> {
    DatabaseManager::new(&Database::default(), ".").connect(config)
}

struct Fixed(TenantId);
impl TenantIdGenerator for Fixed {
    fn generate(&self) -> Result<TenantId, RegistryError> {
        Ok(self.0.clone())
    }
}

async fn exercise(config: ConnectionConfig, driver: Driver) -> laravel::Result<()> {
    let issuer = Authority::new();
    let verifier = issuer.verifier();
    let trusted = tempfile::tempdir()?;
    let slot = trusted.path().join("journal");
    let protection = NativeProtection::provision(&slot, fixture::writer(&config)?)?;
    let connection = connect(config.clone())?;
    // All fixtures must be new empty disposable databases. Never drop or
    // overwrite existing tables to make a test pass.
    let (registry, second) = run_central(issuer.grant_central()?, async {
        tenants::migrate(&connection).await?;
        domains::migrate(&connection).await?;
        fixture::grant(&connection).await?;
        if let Some(writer)=fixture::writer(&config)?{
            let restricted=connect(writer)?;
            for sql in ["UPDATE tenancy_meta SET store_id = store_id","DELETE FROM tenancy_meta","UPDATE tenancy_meta SET schema_version=0","INSERT INTO tenancy_meta (singleton,store_id,schema_version,serial) VALUES (1,'bad',1,0)","ALTER TABLE tenancy_meta ADD COLUMN forbidden BIGINT"] {
                assert!(restricted.query(sql).statement().await.is_err(),"{sql}");
            }
            let unsafe_config=NativeProtection::provision(&trusted.path().join("owner"),Some(config.clone()))?;
            assert!(StoreFormat::Identity.initialize(&unsafe_config,&verifier,&config,&[]).await.is_err());
        }
        if let laravel::config::database::Source::Sqlite(options) = &config.source {
            use std::os::unix::fs::PermissionsExt;
            let path = &options.filename;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))?;
            assert!(
                StoreFormat::Identity.initialize(&protection,&verifier, &config, &[])
                    .await
                    .is_err()
            );
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            let alias = path.with_extension("alias");
            std::os::unix::fs::symlink(path, &alias)?;
            let tenant = ConnectionConfig::sqlite(SqliteOptions::new().filename(alias));
            assert!(
                StoreFormat::Identity.initialize(&protection,&verifier, &config, &[tenant])
                    .await
                    .is_err()
            );
        }
        assert!(
            StoreFormat::Identity.initialize(&protection,&verifier, &config, std::slice::from_ref(&config))
                .await
                .is_err()
        );
        let (first, other) = tokio::join!(
            StoreFormat::Identity.initialize(&protection,&verifier, &config, &[]),
            StoreFormat::Identity.initialize(&protection,&verifier, &config, &[]),
        );
        assert_ne!(
            first.is_ok(),
            other.is_ok(),
            "one initialization must win: {:?}, {:?}",
            first.as_ref().err(),
            other.as_ref().err()
        );
        let registry = first.or(other)?;
        assert_eq!(registry.driver(), driver);
        if matches!(driver, Driver::MySql | Driver::MariaDb) {
            connection.query("REVOKE SELECT ON tenancy_meta FROM 'tenancy_writer'@'%'")
                .unprepared().await?;
            let result = StoreFormat::Identity.open(&protection, &verifier, &config, &[]).await;
            fixture::grant(&connection).await?;
            assert!(result.is_err(), "UPDATE(serial) alone must not allow boot");
        }
        assert!(
            StoreFormat::Identity.initialize(&protection,&verifier, &config, &[])
                .await
                .is_err()
        );
        let second = StoreFormat::Identity.open(&protection,&verifier, &config, &[]).await?;
        Ok::<_, laravel::Error>((registry, second))
    })
    .await??;
    let a: TenantId = "42".parse()?;
    let b = TenantId::from_key(&42_i64)?;
    assert_ne!(a, b);
    assert!(registry.get(&a).await.is_err());
    assert!(
        registry
            .create(&a, &TenantMetadata::default())
            .await
            .is_err()
    );

    // Neither a tenant grant of the correct issuer nor a central grant of
    // another issuer is sufficient to read or mutate this central registry.
    issuer.activate(&a)?;
    run_tenant(issuer.grant_tenant(verifier.snapshot_tenant(&a)?)?, async {
        assert!(registry.get(&a).await.is_err());
        assert!(
            registry
                .create(&a, &TenantMetadata::default())
                .await
                .is_err()
        );
        assert!(registry.resolve_domain("a.example.test").await.is_err());
    })
    .await?;
    let foreign = Authority::new();
    run_central(foreign.grant_central()?, async {
        assert!(registry.get(&a).await.is_err());
        assert!(
            registry
                .create(&a, &TenantMetadata::default())
                .await
                .is_err()
        );
    })
    .await?;

    let b1 = run_central(issuer.grant_central()?, async {
        let metadata = TenantMetadata::parse(r#"{"label":"東京","nested":{"count":2}}"#)?;
        let a0 = registry.create(&a, &metadata).await?;
        assert_eq!(second.get(&a).await?.unwrap().metadata(), &metadata);
        // Same canonical ID and revision number, independently minted store.
        let root = tempfile::tempdir()?;
        let other_config = private_sqlite(root.path().join("foreign.sqlite"))?;
        let other = connect(other_config.clone())?;
        tenants::migrate(&other).await?;
        domains::migrate(&other).await?;
        let other_guard = NativeProtection::provision(&trusted.path().join("other"), None)?;
        let foreign = StoreFormat::Identity
            .initialize(&other_guard, &verifier, &other_config, &[])
            .await?;
        let replay = foreign.create(&a, &metadata).await?;
        assert_eq!(
            registry
                .rotate(replay.revision())
                .await
                .unwrap_err()
                .downcast_ref::<RegistryError>(),
            Some(&RegistryError::ForeignStore)
        );

        // Two handles doing independent work must observe two exact commits.
        let start = connection
            .query("SELECT serial FROM tenancy_meta")
            .scalar::<i64>()
            .await?
            .unwrap();
        let (one_id, two_id) = (
            TenantId::from_key("writer-one")?,
            TenantId::from_key("writer-two")?,
        );
        let (one, two) = tokio::join!(
            registry.create(&one_id, &metadata),
            second.create(&two_id, &metadata)
        );
        let (one, two) = (one?, two?);
        assert_eq!(
            connection
                .query("SELECT serial FROM tenancy_meta")
                .scalar::<i64>()
                .await?,
            Some(start + 2)
        );

        registry.retire(one.revision()).await?;
        second.retire(two.revision()).await?;
        // Hold the actual marker lock in another pool while dropping a writer.
        connection
            .transaction(async |tx| {
                tx.query("UPDATE tenancy_meta SET serial = serial WHERE singleton = 1")
                    .update()
                    .await?;
                let blocked = tokio::time::timeout(
                    std::time::Duration::from_millis(100),
                    second.rotate(a0.revision()),
                )
                .await;
                assert!(blocked.is_err(), "writer must wait until cancellation");
                Ok(())
            })
            .await?;
        second.verify_current(a0.revision()).await?;
        let b0 = second.create(&b, &metadata).await?;
        assert_eq!(
            registry
                .list()
                .await?
                .iter()
                .filter(|row| row.is_active())
                .count(),
            2
        );
        let corrupt = registry.create(&"bad-order".parse()?, &metadata).await?;
        let owned = registry
            .replace_domains(
                corrupt.revision(),
                &["primary.order.test", "b.order.test", "c.order.test"],
            )
            .await?;
        connection
            .query("UPDATE tenancy_domain_order SET domain = 'a.order.test' WHERE domain = 'c.order.test'")
            .update()
            .await?;
        let revision = owned.revision();
        assert!(registry.domains(revision).await.is_err());
        assert!(registry.resolve_domain("primary.order.test").await.is_err());
        assert!(registry.replace_domains(revision, &[]).await.is_err());
        assert!(registry.retire(revision).await.is_err());
        second.verify_current(revision).await?;
        connection
            .query("UPDATE tenancy_domain_order SET domain = 'c.order.test' WHERE domain = 'a.order.test'")
            .update()
            .await?;
        registry.retire(revision).await?;
        let concurrent: TenantId = "concurrent".parse()?;
        let (left, right) = tokio::join!(
            registry.create(&concurrent, &metadata),
            second.create(&concurrent, &metadata)
        );
        assert_ne!(
            left.is_ok(),
            right.is_ok(),
            "exactly one concurrent tenant creation must succeed"
        );
        let created = registry.get(&concurrent).await?.unwrap();
        let another: TenantId = "another".parse()?;
        let another = second.create(&another, &metadata).await?;
        let (left, right) = tokio::join!(
            registry.replace_domains(created.revision(), &["contested.example.test"]),
            second.replace_domains(another.revision(), &["contested.example.test"]),
        );
        assert_ne!(left.is_ok(), right.is_ok(), "one domain owner only");
        let owner = registry
            .resolve_domain("contested.example.test")
            .await?
            .unwrap();
        assert_eq!(
            owner.tenant_id(),
            if left.is_ok() {
                created.tenant_id()
            } else {
                another.tenant_id()
            }
        );
        assert_eq!(second.find(&a).await?, Some(a.clone()));
        assert_eq!(
            registry
                .create_generated(&Fixed(a.clone()), None, &metadata, 2)
                .await
                .unwrap_err()
                .downcast_ref::<RegistryError>(),
            Some(&RegistryError::CollisionLimit)
        );
        assert!(registry.resolve_domain("a.example.test").await?.is_none());
        let a1 = registry
            .replace_domains(a0.revision(), &["A.Example.test", "alias.example.test"])
            .await?;
        assert_eq!(
            second
                .resolve_domain("a.example.test")
                .await?
                .unwrap()
                .tenant_id(),
            &a
        );
        assert!(second.verify_current(a0.revision()).await.is_err());
        assert!(
            second
                .replace_domains(b0.revision(), &["partial.example.test", "a.example.test"])
                .await
                .is_err()
        );
        assert_eq!(second.domains(b0.revision()).await?, Vec::<String>::new());
        assert!(
            registry
                .resolve_domain("partial.example.test")
                .await?
                .is_none()
        );
        assert_eq!(
            second.domains(a1.revision()).await?,
            vec!["a.example.test", "alias.example.test"]
        );
        let a1 = registry.replace_domains(a1.revision(), &["alias.example.test", "a.example.test"]).await?;
        let (a2, b1) = second
            .transfer_domain("a.example.test", a1.revision(), b0.revision())
            .await?;
        assert_eq!(
            registry.domains(a2.revision()).await?,
            vec!["alias.example.test"]
        );
        assert_eq!(
            registry
                .resolve_domain("a.example.test")
                .await?
                .unwrap()
                .tenant_id(),
            &b
        );
        assert_eq!(
            registry.domains(b1.revision()).await?,
            vec!["a.example.test"]
        );
        let (first, next) =
            tokio::join!(registry.rotate(a2.revision()), second.rotate(a2.revision()));
        assert_ne!(first.is_ok(), next.is_ok());
        let current = registry.get(&a).await?.unwrap();
        let removed = registry.retire(current.revision()).await?;
        assert!(!removed.is_active());
        assert!(registry.find(&a).await?.is_none());
        assert!(
            registry
                .resolve_domain("alias.example.test")
                .await?
                .is_none()
        );
        assert!(second.create(&a, &metadata).await.is_err());

        Ok::<_, laravel::Error>(b1)
    })
    .await??;
    registry_contract::exercise(&issuer, &registry, &second).await?;
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = events.clone();
    let registry = registry.with_observer(move |stage, event| {
        sink.lock().unwrap().push((stage, event.clone()));
    });
    registry_contract::exercise_lifecycle(&issuer, &registry, &second, &events).await?;
    run_central(issuer.grant_central()?, async {
        // Explicit out-of-band SQL is prohibited in the application. These
        // disposable fixtures simulate tampering on every supported driver.
        // Both handles observe the committed serial before the rollback.
        registry.verify_current(b1.revision()).await?;
        second.verify_current(b1.revision()).await?;
        let serial = connection
            .query("SELECT serial FROM tenancy_meta")
            .scalar::<i64>()
            .await?
            .unwrap();
        assert!(serial > 0);
        connection
            .query("UPDATE tenancy_meta SET serial = serial - 1 WHERE singleton = 1")
            .statement()
            .await?;
        // A write cannot hide a single-step rollback by incrementing the
        // marker: its increment must exceed its known committed lower bound.
        assert!(registry.rotate(b1.revision()).await.is_err());
        assert!(second.get(&b).await.is_err());
        assert_eq!(
            connection
                .query("SELECT serial FROM tenancy_meta")
                .scalar::<i64>()
                .await?,
            Some(serial - 1)
        );
        let reviewed_reopen = async || {
            let incident = protection.incident(&verifier).await?.expect("durable quarantine");
            assert!(StoreFormat::Identity.open(&protection, &verifier, &config, &[]).await.is_err());
            assert!(protection.reconcile(&verifier, &config, &[], &incident, serial+1).await.is_err());
            protection.reconcile(&verifier, &config, &[], &incident, serial).await?;
            assert!(protection.reconcile(&verifier, &config, &[], &incident, serial).await.is_err());
            assert!(second.get(&b).await.is_err());
            StoreFormat::Identity.open(&protection, &verifier, &config, &[]).await
        };
        // Simulate reviewed restoration only in this disposable test. The
        // previously quarantined handles must not silently resume.
        connection
            .query("UPDATE tenancy_meta SET serial = serial + 1 WHERE singleton = 1")
            .statement()
            .await?;
        assert!(registry.get(&b).await.is_err());
        assert!(second.get(&b).await.is_err());
        let inspected = reviewed_reopen().await?;
        inspected.verify_current(b1.revision()).await?;
        // A fresh process cannot adopt either an old snapshot or an unexplained advance.
        let fresh=NativeProtection::load(&slot,fixture::writer(&config)?)?;
        for (change,undo) in [
            ("UPDATE tenancy_meta SET serial=serial-1","UPDATE tenancy_meta SET serial=serial+1"),
            ("UPDATE tenancy_meta SET serial=serial+9","UPDATE tenancy_meta SET serial=serial-9"),
        ] {
            connection.query(change).statement().await?;
            assert!(StoreFormat::Identity.open(&fresh,&verifier,&config,&[]).await.is_err());
            let incident=fresh.incident(&verifier).await?.unwrap();
            assert!(fresh.reconcile(&verifier,&config,&[],&incident,serial).await.is_err());
            connection.query(undo).statement().await?;
            fresh.reconcile(&verifier,&config,&[],&incident,serial).await?;
        }
        // Missing table can fail during the lock query before row decoding.
        let live=StoreFormat::Identity.open(&fresh,&verifier,&config,&[]).await?;
        connection.query("ALTER TABLE tenancy_meta RENAME TO removed_meta").unprepared().await?;
        assert!(live.rotate(b1.revision()).await.is_err());
        connection.query("ALTER TABLE removed_meta RENAME TO tenancy_meta").unprepared().await?;
        assert!(live.get(&b).await.is_err());
        let incident=fresh.incident(&verifier).await?.unwrap();
        fresh.reconcile(&verifier,&config,&[],&incident,serial).await?;
        let inspected=StoreFormat::Identity.open(&fresh,&verifier,&config,&[]).await?;

        connection
            .query("UPDATE tenancy_meta SET schema_version = schema_version + 1 WHERE singleton = 1")
            .statement()
            .await?;
        assert!(inspected.get(&b).await.is_err());
        assert!(StoreFormat::Identity.open(&protection,&verifier, &config, &[]).await.is_err());
        connection
            .query("UPDATE tenancy_meta SET schema_version = schema_version - 1 WHERE singleton = 1")
            .statement()
            .await?;
        assert!(inspected.get(&b).await.is_err());

        let inspected = reviewed_reopen().await?;
        connection
            .query("INSERT INTO tenancy_meta (singleton, store_id, schema_version, serial) SELECT 2, store_id, schema_version, serial FROM tenancy_meta WHERE singleton = 1")
            .statement()
            .await?;
        assert!(inspected.get(&b).await.is_err());
        assert!(StoreFormat::Identity.open(&protection,&verifier, &config, &[]).await.is_err());
        connection
            .query("DELETE FROM tenancy_meta WHERE singleton = 2")
            .statement()
            .await?;
        assert!(inspected.get(&b).await.is_err());

        let inspected = reviewed_reopen().await?;
        connection
            .query("UPDATE tenancy_meta SET store_id = '00000000-0000-4000-8000-000000000001' WHERE singleton = 1")
            .statement()
            .await?;
        assert!(StoreFormat::Identity.open(&fresh,&verifier,&config,&[]).await.is_err());
        assert!(inspected.get(&b).await.is_err());
        assert!(inspected.rotate(b1.revision()).await.is_err());
        connection
            .query("DELETE FROM tenancy_meta")
            .statement()
            .await?;
        assert!(StoreFormat::Identity.open(&protection,&verifier, &config, &[]).await.is_err());
        assert!(StoreFormat::Identity.initialize(&protection,&verifier, &config, &[]).await.is_err());
        assert!(connection.schema().has_table("tenancy_meta").await?);
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

// Simulate an incomplete canonical domain migration and a reviewed,
// empty-only additive Laravel migration. Never drop application tables.
async fn exercise_legacy(config: ConnectionConfig) -> laravel::Result<()> {
    let issuer = Authority::new();
    let verifier = issuer.verifier();
    let trusted = tempfile::tempdir()?;
    let slot = trusted.path().join("journal");
    let protection = NativeProtection::provision(&slot, fixture::writer(&config)?)?;
    let connection = connect(config.clone())?;
    run_central(issuer.grant_central()?, async {
        tenants::migrate(&connection).await?;
        connection
            .schema()
            .create("tenancy_domain_order", |table| {
                table.string("domain").length(253).primary();
                table.string("identity_hash").length(64);
                table
                    .foreign("identity_hash")
                    .references("tenancy_revisions", "identity_hash");
            })
            .await?;
        assert!(
            StoreFormat::Identity
                .initialize(&protection, &verifier, &config, &[])
                .await
                .is_err()
        );
        for sql in [
            "SELECT COUNT(*) FROM tenancy_meta",
            "SELECT COUNT(*) FROM tenancy_revisions",
            "SELECT COUNT(*) FROM tenancy_domain_order",
        ] {
            assert_eq!(connection.query(sql).scalar::<i64>().await?, Some(0));
        }
        // Test fixture owns the database exclusively; do not run this on
        // populated/active stores, or retry blindly after partial DDL.
        connection
            .schema()
            .alter("tenancy_domain_order", |table| {
                table.big_integer("domain_order").default(0i64);
            })
            .await?;
        // Interrupted upgrade: columns exist but the unique index is absent.
        assert!(
            StoreFormat::Identity
                .initialize(&protection, &verifier, &config, &[])
                .await
                .is_err()
        );
        assert_eq!(
            connection
                .query("SELECT COUNT(*) FROM tenancy_meta")
                .scalar::<i64>()
                .await?,
            Some(0)
        );
        connection
            .schema()
            .alter("tenancy_domain_order", |table| {
                table.unique(["identity_hash", "domain_order"]);
            })
            .await?;
        fixture::grant(&connection).await?;
        let registry = StoreFormat::Identity
            .initialize(&protection, &verifier, &config, &[])
            .await?;
        let tenant: TenantId = "legacy-upgrade".parse()?;
        let item = registry.create(&tenant, &TenantMetadata::default()).await?;
        let updated = registry
            .replace_domains(
                item.revision(),
                &["legacy.example.test", "alias.example.test"],
            )
            .await?;
        assert_eq!(registry.domains(updated.revision()).await?.len(), 2);
        // An old-layout table with data must not be ignored in favor of a
        // newly created registry. Verify both open and initialize fail closed.
        connection
            .query("CREATE TABLE tenancy_native_meta (sentinel BIGINT PRIMARY KEY)")
            .statement()
            .await?;
        connection
            .query("INSERT INTO tenancy_native_meta VALUES (42)")
            .statement()
            .await?;
        for result in [
            StoreFormat::Identity
                .open(&protection, &verifier, &config, &[])
                .await,
            StoreFormat::Identity
                .initialize(&protection, &verifier, &config, &[])
                .await,
        ] {
            let error = result.err().expect("mixed layouts must be refused");
            assert!(error.to_string().contains("legacy central registry schema"));
        }
        assert_eq!(
            connection
                .query("SELECT sentinel FROM tenancy_native_meta")
                .scalar::<i64>()
                .await?,
            Some(42)
        );
        assert_eq!(
            connection
                .query("SELECT COUNT(*) FROM tenancy_revisions")
                .scalar::<i64>()
                .await?,
            Some(1)
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn sqlite_legacy_or_colliding_schema_refuses_ddl_and_marker() -> laravel::Result<()> {
    for existing in [
        "tenancy_native_meta",
        "tenancy_registry_meta",
        "tenancy_domain_order",
        "tenancy_revisions",
    ] {
        let root = tempfile::tempdir()?;
        let config = private_sqlite(root.path().join("legacy.sqlite"))?;
        let trusted = tempfile::tempdir()?;
        let slot = trusted.path().join("journal");
        let protection = NativeProtection::provision(&slot, fixture::writer(&config)?)?;
        let db = connect(config.clone())?;
        db.schema()
            .create(existing, |table| {
                table.big_integer("sentinel").primary();
            })
            .await?;
        let (insert, select) = match existing {
            "tenancy_native_meta" => (
                "INSERT INTO tenancy_native_meta VALUES (42)",
                "SELECT sentinel FROM tenancy_native_meta",
            ),
            "tenancy_registry_meta" => (
                "INSERT INTO tenancy_registry_meta VALUES (42)",
                "SELECT sentinel FROM tenancy_registry_meta",
            ),
            "tenancy_domain_order" => (
                "INSERT INTO tenancy_domain_order VALUES (42)",
                "SELECT sentinel FROM tenancy_domain_order",
            ),
            _ => (
                "INSERT INTO tenancy_revisions VALUES (42)",
                "SELECT sentinel FROM tenancy_revisions",
            ),
        };
        db.query(insert).statement().await?;
        let error = tenants::migrate(&db).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("central registry schema conflict")
        );
        assert!(!db.schema().has_table("tenancy_meta").await?);
        assert!(db.schema().has_table(existing).await?);
        let issuer = Authority::new();
        run_central(issuer.grant_central()?, async {
            assert!(
                StoreFormat::Identity
                    .initialize(&protection, &issuer.verifier(), &config, &[])
                    .await
                    .is_err()
            );
            assert!(
                StoreFormat::Identity
                    .open(&protection, &issuer.verifier(), &config, &[])
                    .await
                    .is_err()
            );
            Ok::<_, laravel::Error>(())
        })
        .await??;
        assert_eq!(db.query(select).scalar::<i64>().await?, Some(42));
    }
    Ok(())
}

#[tokio::test]
async fn sqlite_rejects_triggers_before_marking() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let config = private_sqlite(root.path().join("central.sqlite"))?;
    let trusted = tempfile::tempdir()?;
    let slot = trusted.path().join("journal");
    let protection = NativeProtection::provision(&slot, fixture::writer(&config)?)?;
    let db = connect(config.clone())?;
    let issuer = Authority::new();
    run_central(issuer.grant_central()?, async {
        tenants::migrate(&db).await?;
        domains::migrate(&db).await?;
        db.query("CREATE TRIGGER unexpected AFTER INSERT ON tenancy_meta BEGIN SELECT 1; END")
            .statement()
            .await?;
        assert!(
            StoreFormat::Identity
                .initialize(&protection, &issuer.verifier(), &config, &[])
                .await
                .is_err()
        );
        assert_eq!(
            db.query("SELECT COUNT(*) FROM tenancy_meta")
                .scalar::<i64>()
                .await?,
            Some(0)
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn sqlite_metadata_changed_inside_write_rolls_back_and_quarantines_handle()
-> laravel::Result<()> {
    for trigger in [
        "CREATE TRIGGER unexpected AFTER INSERT ON tenancy_revisions BEGIN UPDATE tenancy_meta SET serial = serial + 1; END",
        "CREATE TRIGGER unexpected AFTER UPDATE OF serial ON tenancy_meta WHEN NEW.serial = OLD.serial + 1 BEGIN UPDATE tenancy_meta SET serial = serial + 2; END",
    ] {
        let root = tempfile::tempdir()?;
        let config = private_sqlite(root.path().join("central.sqlite"))?;
        let trusted = tempfile::tempdir()?;
        let slot = trusted.path().join("journal");
        let protection = NativeProtection::provision(&slot, fixture::writer(&config)?)?;
        let db = connect(config.clone())?;
        let issuer = Authority::new();
        let verifier = issuer.verifier();
        run_central(issuer.grant_central()?, async {
            tenants::migrate(&db).await?;
            domains::migrate(&db).await?;
            let registry = StoreFormat::Identity
                .initialize(&protection, &verifier, &config, &[])
                .await?;
            // Simulate an unauthorized schema change after a successful open.
            db.query(trigger).statement().await?;
            let id: TenantId = "unexpected-write".parse()?;
            assert!(
                registry
                    .create(&id, &TenantMetadata::default())
                    .await
                    .is_err()
            );
            assert_eq!(
                db.query("SELECT COUNT(*) FROM tenancy_revisions")
                    .scalar::<i64>()
                    .await?,
                Some(0)
            );
            assert_eq!(
                db.query("SELECT serial FROM tenancy_meta")
                    .scalar::<i64>()
                    .await?,
                Some(0)
            );
            // Removing the test-created trigger cannot reset the live quarantine.
            db.query("DROP TRIGGER unexpected").statement().await?;
            assert!(registry.get(&id).await.is_err());
            assert!(
                registry
                    .create(&id, &TenantMetadata::default())
                    .await
                    .is_err()
            );
            Ok::<_, laravel::Error>(())
        })
        .await??;
    }
    Ok(())
}

#[tokio::test]
async fn malformed_sqlite_marker_quarantines_after_restoration() -> laravel::Result<()> {
    for sql in [
        "UPDATE tenancy_meta SET serial = 'bad'",
        "UPDATE tenancy_meta SET store_id = X'FF'",
        "UPDATE tenancy_meta SET store_id = CAST(X'FF' AS TEXT)",
    ] {
        check_quarantine(sql).await?;
    }
    Ok(())
}

async fn check_quarantine(sql: &'static str) -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let config = private_sqlite(root.path().join("central.sqlite"))?;
    let trusted = tempfile::tempdir()?;
    let slot = trusted.path().join("journal");
    let protection = NativeProtection::provision(&slot, fixture::writer(&config)?)?;
    let db = connect(config.clone())?;
    let issuer = Authority::new();
    let verifier = issuer.verifier();
    run_central(issuer.grant_central()?, async {
        tenants::migrate(&db).await?;
        domains::migrate(&db).await?;
        let registry = StoreFormat::Identity
            .initialize(&protection, &verifier, &config, &[])
            .await?;
        let id: TenantId = "invalid-marker".parse()?;
        let store = db
            .query("SELECT store_id FROM tenancy_meta")
            .scalar::<String>()
            .await?
            .unwrap();
        db.query(sql).statement().await?;
        assert!(registry.get(&id).await.is_err());
        db.query("UPDATE tenancy_meta SET serial = 0, store_id = ?")
            .bind(store)
            .statement()
            .await?;
        assert!(registry.get(&id).await.is_err(), "{sql}");
        assert!(
            StoreFormat::Identity
                .open(&protection, &verifier, &config, &[])
                .await
                .is_err(),
            "{sql}"
        );
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn reconciliation_cannot_resume_under_a_new_grant() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let config = private_sqlite(root.path().join("central.sqlite"))?;
    let slot = root.path().join("journal");
    let protection = NativeProtection::provision(&slot, None)?;
    let db = connect(config.clone())?;
    let issuer = Authority::new();
    let verifier = issuer.verifier();
    let incident = run_central(issuer.grant_central()?, async {
        tenants::migrate(&db).await?;
        domains::migrate(&db).await?;
        StoreFormat::Identity
            .initialize(&protection, &verifier, &config, &[])
            .await?;
        db.query("UPDATE tenancy_meta SET serial = 1")
            .statement()
            .await?;
        assert!(
            StoreFormat::Identity
                .open(&protection, &verifier, &config, &[])
                .await
                .is_err()
        );
        db.query("UPDATE tenancy_meta SET serial = 0")
            .statement()
            .await?;
        Ok::<_, laravel::Error>(protection.incident(&verifier).await?.unwrap())
    })
    .await??;
    let lock = std::fs::File::open(slot)?;
    lock.try_lock()?;
    let mut recovery = std::pin::pin!(protection.reconcile(&verifier, &config, &[], &incident, 0));
    run_central(
        issuer.grant_central()?,
        std::future::poll_fn(|cx| {
            assert!(recovery.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        }),
    )
    .await?;
    drop(lock);
    let error = run_central(issuer.grant_central()?, recovery)
        .await?
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<stero_tenancy::ScopeError>(),
        Some(&stero_tenancy::ScopeError::Conflict)
    );
    assert_eq!(
        run_central(issuer.grant_central()?, protection.incident(&verifier)).await??,
        Some(incident.clone())
    );
    Ok(())
}

#[tokio::test]
async fn domains_rejects_unrelated_empty_predecessors() -> laravel::Result<()> {
    for (rename, create) in [
        (
            "ALTER TABLE tenancy_meta RENAME TO original",
            "CREATE TABLE tenancy_meta (other INTEGER)",
        ),
        (
            "ALTER TABLE tenancy_revisions RENAME TO original",
            "CREATE TABLE tenancy_revisions (identity_hash VARCHAR(64) PRIMARY KEY)",
        ),
    ] {
        let root = tempfile::tempdir()?;
        let db = connect(private_sqlite(root.path().join("central.sqlite"))?)?;
        tenants::migrate(&db).await?;
        db.query(rename).statement().await?;
        db.query(create).statement().await?;
        assert!(domains::migrate(&db).await.is_err());
        assert!(!db.schema().has_table("tenancy_domain_order").await?);
    }
    Ok(())
}

#[tokio::test]
async fn application_tenant_and_domain_ownership() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let config = private_sqlite(root.path().join("application.sqlite"))?;
    let trusted = tempfile::tempdir()?;
    let protection = NativeProtection::provision(&trusted.path().join("journal"), None)?;
    let db = connect(config.clone())?;
    application_tenants::migrate(&db).await?;
    db.schema()
        .alter("tenants", |table| {
            table.string("name").nullable().index();
        })
        .await?;
    application_domains::migrate(&db).await?;
    db.schema()
        .alter("domains", |table| {
            table.string("label").nullable();
        })
        .await?;
    tenants::migrate(&db).await?;
    domains::migrate_application(&db).await?;
    let issuer = Authority::new();
    run_central(issuer.grant_central()?, async {
        let registry = StoreFormat::Identity
            .initialize(&protection, &issuer.verifier(), &config, &[])
            .await?;
        let first: TenantId = "971ad30f-2614-4ba6-adb3-84c50469babc".parse()?;
        let second: TenantId = "school-east".parse()?;
        for invalid in [
            TenantId::from_key(&42_i64)?,
            "a".repeat(37).parse()?,
            TenantId::parse_key::<laravel::str::Uuid>(first.as_str())?,
        ] {
            assert!(
                registry
                    .create(&invalid, &TenantMetadata::default())
                    .await
                    .is_err()
            );
        }
        db.query("INSERT INTO tenants (id,name) VALUES (?, 'school')")
            .bind(first.as_str())
            .statement()
            .await?;
        db.query("INSERT INTO domains (domain,tenant_id,label) VALUES ('a.example.test',?,'main')")
            .bind(first.as_str())
            .statement()
            .await?;
        let a = registry.create(&first, &TenantMetadata::default()).await?;
        let b = registry.create(&second, &TenantMetadata::default()).await?;
        assert!(registry.resolve_domain("a.example.test").await?.is_none());
        assert!(
            registry
                .replace_domains(b.revision(), &["a.example.test"])
                .await
                .is_err()
        );
        let a = registry
            .replace_domains(a.revision(), &["a.example.test", "alias.example.test"])
            .await?;
        assert_eq!(
            registry
                .resolve_domain("alias.example.test")
                .await?
                .unwrap()
                .tenant_id(),
            &first
        );
        registry
            .transfer_domain("a.example.test", a.revision(), b.revision())
            .await?;
        assert_eq!(
            registry
                .resolve_domain("a.example.test")
                .await?
                .unwrap()
                .tenant_id(),
            &second
        );
        assert_eq!(
            db.query("SELECT tenant_id FROM domains WHERE id=1 AND label='main'")
                .scalar::<String>()
                .await?
                .as_deref(),
            Some(second.as_str())
        );
        db.query("UPDATE domains SET tenant_id=? WHERE id=1")
            .bind(first.as_str())
            .update()
            .await?;
        assert!(registry.resolve_domain("a.example.test").await.is_err());
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn native_sqlite_registry() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    exercise(
        private_sqlite(root.path().join("native.sqlite"))?,
        Driver::Sqlite,
    )
    .await
}

#[tokio::test]
async fn native_sqlite_legacy_upgrade() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    exercise_legacy(private_sqlite(root.path().join("legacy.sqlite"))?).await
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires an empty disposable PostgreSQL tenancy_native_registry database on loopback"]
async fn native_postgres_registry() -> laravel::Result<()> {
    exercise(
        ConnectionConfig::postgres(postgres_options("tenancy_native_registry")?),
        Driver::Postgres,
    )
    .await
}

#[cfg(feature = "postgres")]
fn postgres_options(database: &str) -> laravel::Result<laravel::config::database::PostgresOptions> {
    use laravel::config::database::{PostgresOptions, SslMode};
    let port = std::env::var("TENANCY_NATIVE_POSTGRES_PORT")?.parse()?;
    Ok(PostgresOptions::new()
        .host("127.0.0.1")
        .port(port)
        .database(database)
        .username("tenancy_native")
        .password(std::env::var("TENANCY_NATIVE_TEST_PASSWORD")?)
        .ssl_mode(SslMode::Disable))
}

#[cfg(feature = "mysql")]
fn mysql_options(database: &str) -> laravel::Result<laravel::config::database::MySqlOptions> {
    use laravel::config::database::{MySqlOptions, SslMode};
    Ok(MySqlOptions::new()
        .host("127.0.0.1")
        .port(std::env::var("TENANCY_NATIVE_MYSQL_PORT")?.parse()?)
        .database(database)
        .username("tenancy_native")
        .password(std::env::var("TENANCY_NATIVE_TEST_PASSWORD")?)
        .ssl_mode(SslMode::Disable))
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires an empty disposable MySQL tenancy_native_registry database on loopback"]
async fn native_mysql_registry() -> laravel::Result<()> {
    exercise(
        ConnectionConfig::mysql(mysql_options("tenancy_native_registry")?),
        Driver::MySql,
    )
    .await
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires an empty disposable MariaDB tenancy_native_registry database on loopback"]
async fn native_mariadb_registry() -> laravel::Result<()> {
    exercise(
        ConnectionConfig::mariadb(mysql_options("tenancy_native_registry")?),
        Driver::MariaDb,
    )
    .await
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a new empty disposable PostgreSQL tenancy_native_registry_legacy database"]
async fn native_postgres_legacy_upgrade() -> laravel::Result<()> {
    exercise_legacy(ConnectionConfig::postgres(postgres_options(
        "tenancy_native_registry_legacy",
    )?))
    .await
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires a new empty disposable MySQL tenancy_native_registry_legacy database"]
async fn native_mysql_legacy_upgrade() -> laravel::Result<()> {
    exercise_legacy(ConnectionConfig::mysql(mysql_options(
        "tenancy_native_registry_legacy",
    )?))
    .await
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires a new empty disposable MariaDB tenancy_native_registry_legacy database"]
async fn native_mariadb_legacy_upgrade() -> laravel::Result<()> {
    exercise_legacy(ConnectionConfig::mariadb(mysql_options(
        "tenancy_native_registry_legacy",
    )?))
    .await
}

#[tokio::test]
async fn empty_store_cannot_be_reenrolled_or_run_without_trusted_evidence() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let config = private_sqlite(root.path().join("central.sqlite"))?;
    let db = connect(config.clone())?;
    let slot = root.path().join("protected");
    let control = NativeProtection::provision(&slot, None)?;
    assert!(NativeProtection::provision(&slot, None).is_err());
    let issuer = Authority::new();
    let verifier = issuer.verifier();
    run_central(issuer.grant_central()?, async {
        tenants::migrate(&db).await?;
        domains::migrate(&db).await?;
        let registry = StoreFormat::Identity
            .initialize(&control, &verifier, &config, &[])
            .await?;
        let id: TenantId = "never-created".parse()?;
        let state = slot.join("state");
        let saved = slot.join("saved");
        std::fs::rename(&state, &saved)?;
        assert!(
            registry
                .create(&id, &TenantMetadata::default())
                .await
                .is_err()
        );
        assert!(
            StoreFormat::Identity
                .open(&control, &verifier, &config, &[])
                .await
                .is_err()
        );
        assert!(
            StoreFormat::Identity
                .initialize(&control, &verifier, &config, &[])
                .await
                .is_err()
        );
        std::fs::rename(&saved, &state)?;
        db.query("DELETE FROM tenancy_meta").statement().await?;
        assert!(
            StoreFormat::Identity
                .initialize(&control, &verifier, &config, &[])
                .await
                .is_err()
        );
        assert!(
            StoreFormat::Identity
                .open(&control, &verifier, &config, &[])
                .await
                .is_err()
        );
        assert!(control.incident(&verifier).await?.is_some());
        assert_eq!(
            db.query("SELECT COUNT(*) FROM tenancy_meta")
                .scalar::<i64>()
                .await?,
            Some(0)
        );
        assert_eq!(
            db.query("SELECT COUNT(*) FROM tenancy_revisions")
                .scalar::<i64>()
                .await?,
            Some(0)
        );
        Ok::<_, laravel::Error>(())
    })
    .await?
}
