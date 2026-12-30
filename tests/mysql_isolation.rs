use std::{sync::Arc, time::Duration};

use laravel::{
    config::database::{ConnectionConfig, Database, MySqlOptions, SslMode},
    db::{self, Connection, DatabaseManager},
};
use rust_tenancy_lab::{
    Authority, TenantId,
    database::{MySqlFlavor, ServerPoolLimits, TenantDatabases},
    durable::{DurableAuthority, DurableTenantGrant, run_durable_tenant},
    persistent_registry::{SqliteRegistry, TenantMetadata},
    run_central,
};
use tokio::sync::oneshot;

#[path = "support/fleet_lifecycle.rs"]
#[cfg_attr(
    feature = "postgres",
    allow(dead_code, reason = "shared PostgreSQL CLI fixture")
)]
mod fleet_lifecycle;

#[path = "support/native_lifecycle.rs"]
mod native_lifecycle;

#[tokio::test]
async fn mysql_compatible_fleet_lifecycle_uses_actual_console_provider() -> laravel::Result<()> {
    mysql_lifecycle(false).await
}

#[tokio::test]
#[ignore = "requires a separate fresh disposable MySQL or MariaDB fleet fixture"]
async fn mysql_native_tenant_files() -> laravel::Result<()> {
    mysql_lifecycle(true).await
}

async fn mysql_lifecycle(native_files: bool) -> laravel::Result<()> {
    use laravel::str::Uuid;
    use rust_tenancy_lab::{
        database::{MySqlProvisioner, ServerAllocation},
        durable::console::FleetConsole,
    };

    let flavor = match std::env::var("TENANCY_MYSQL_FLAVOR")?.as_str() {
        "mysql" => MySqlFlavor::MySql,
        "mariadb" => MySqlFlavor::MariaDb,
        _ => return Err(std::io::Error::other("invalid fixture dialect").into()),
    };
    let options = MySqlOptions::new()
        .host("127.0.0.1")
        .port(std::env::var("TENANCY_MYSQL_PORT")?.parse()?)
        .password("fixture-admin")
        .ssl_mode(SslMode::Disable);
    let admin = native(flavor, options.clone())?;
    admin
        .query("CREATE DATABASE fleet55_central")
        .unprepared()
        .await?;
    admin.close().await;
    let central = options.clone().database("fleet55_central");
    fleet_lifecycle::central_fixture(native(flavor, central.clone())?).await?;
    let directory = tempfile::tempdir()?;
    let issuer = Authority::new();
    let (registry, provisioner) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(&issuer.verifier(), directory.path().join("registry.db"))
                .await?,
        );
        registry.install_database_events().await?;
        let a = "a".parse::<TenantId>()?;
        let b = "b".parse::<TenantId>()?;
        let a_record = registry.create(&a, &TenantMetadata::default()).await?;
        let b_record = registry.create(&b, &TenantMetadata::default()).await?;
        registry
            .create(&"unmapped".parse()?, &TenantMetadata::default())
            .await?;
        let provisioner = Arc::new(MySqlProvisioner::new(
            registry.clone(),
            flavor,
            central,
            "fleet55_",
            "_db",
            [
                ServerAllocation {
                    tenant: a,
                    database_component: "a".into(),
                    runtime_role: "fleet55_a".into(),
                    allocation_id: Uuid::from_u128(551),
                },
                ServerAllocation {
                    tenant: b,
                    database_component: "b".into(),
                    runtime_role: "fleet55_b".into(),
                    allocation_id: Uuid::from_u128(552),
                },
            ],
        )?);
        for record in [&a_record, &b_record] {
            provisioner.prepare_runtime_login(record.revision()).await?;
            provisioner.create(record.revision()).await?;
        }
        Ok::<_, laravel::Error>((registry, provisioner))
    })
    .await??;
    if native_files {
        issuer.activate(&"a".parse()?)?;
        issuer.activate(&"b".parse()?)?;
        return native_lifecycle::exercise_server(
            &issuer,
            &registry,
            |files| {
                FleetConsole::new(
                    DurableAuthority::new(issuer.clone(), registry.clone())?,
                    Arc::new(fleet_lifecycle::Admin),
                )
                .with_mysql_lifecycle(provisioner.clone(), files, vec![])
            },
            |name| native(flavor, options.clone().database(name)),
        )
        .await;
    }
    let (migrations, seeders) = fleet_lifecycle::manifests();
    let service = FleetConsole::new(
        DurableAuthority::new(issuer.clone(), registry.clone())?,
        Arc::new(fleet_lifecycle::Admin),
    )
    .with_mysql_lifecycle(provisioner, migrations, seeders)?;
    fleet_lifecycle::exercise(
        service,
        &issuer,
        &registry,
        |name| native(flavor, options.clone().database(name)),
        false,
    )
    .await
}

#[derive(db::FromRow)]
struct Record {
    marker: String,
}

fn native(flavor: MySqlFlavor, options: MySqlOptions) -> laravel::Result<Connection> {
    let config = match flavor {
        MySqlFlavor::MySql => ConnectionConfig::mysql(options),
        MySqlFlavor::MariaDb => ConnectionConfig::mariadb(options),
    };
    let manager = DatabaseManager::new(&Database::default(), ".");
    manager.add_connection("fixture", config);
    manager.connection("fixture")
}

async fn grant(
    issuer: &Authority,
    durable: &DurableAuthority,
    tenant: &TenantId,
) -> laravel::Result<DurableTenantGrant> {
    run_central(issuer.grant_central()?, async {
        Ok(durable.authorize(durable.observe(tenant).await?)?)
    })
    .await?
}

fn limits(total: u32) -> laravel::Result<ServerPoolLimits> {
    ServerPoolLimits::new(
        1.try_into()?,
        total.try_into()?,
        Duration::from_millis(500),
        Duration::from_secs(1),
    )
}

#[tokio::test]
async fn real_server_isolates_crud_and_fences_pool_and_credential_rotation() -> laravel::Result<()>
{
    let flavor = match std::env::var("TENANCY_MYSQL_FLAVOR")?.as_str() {
        "mysql" => MySqlFlavor::MySql,
        "mariadb" => MySqlFlavor::MariaDb,
        _ => return Err(std::io::Error::other("invalid fixture dialect").into()),
    };
    let port = std::env::var("TENANCY_MYSQL_PORT")?.parse()?;
    tokio::time::timeout(Duration::from_secs(60), exercise(flavor, port)).await?
}

async fn exercise(flavor: MySqlFlavor, port: u16) -> laravel::Result<()> {
    let endpoint = MySqlOptions::new()
        .host("127.0.0.1")
        .port(port)
        .ssl_mode(SslMode::Disable);
    let admin = native(flavor, endpoint.clone().password("fixture-admin"))?;
    let version = admin
        .query("SELECT VERSION()")
        .scalar::<String>()
        .await?
        .unwrap();
    assert_eq!(version.contains("MariaDB"), flavor == MySqlFlavor::MariaDb);
    eprintln!("{} {version}", admin.driver_name());

    for sql in [
        "CREATE DATABASE tenancylaba",
        "CREATE DATABASE tenancylabb",
        "CREATE DATABASE tenancylabcentral",
        "CREATE USER 'labusera'@'%' IDENTIFIED BY 'fixture-a'",
        "CREATE USER 'labuserb'@'%' IDENTIFIED BY 'fixture-b'",
        "GRANT SELECT, INSERT, UPDATE, DELETE ON tenancylaba.* TO 'labusera'@'%'",
        "GRANT SELECT, INSERT, UPDATE, DELETE ON tenancylabb.* TO 'labuserb'@'%'",
        "CREATE TABLE tenancylaba.records (id BIGINT PRIMARY KEY, marker VARCHAR(64) NOT NULL)",
        "CREATE TABLE tenancylabb.records (id BIGINT PRIMARY KEY, marker VARCHAR(64) NOT NULL)",
        "CREATE TABLE tenancylabcentral.records (id BIGINT PRIMARY KEY, marker VARCHAR(64) NOT NULL)",
        "INSERT INTO tenancylaba.records VALUES (1, 'a')",
        "INSERT INTO tenancylabb.records VALUES (1, 'b')",
        "INSERT INTO tenancylabcentral.records VALUES (1, 'central')",
    ] {
        admin.query(sql).unprepared().await?;
    }
    let a_options = endpoint
        .clone()
        .database("tenancylaba")
        .username("labusera")
        .password("fixture-a");
    let b_options = endpoint
        .database("tenancylabb")
        .username("labuserb")
        .password("fixture-b");
    let runtime = native(flavor, a_options.clone())?;
    assert!(
        runtime
            .query("SELECT marker FROM tenancylabb.records")
            .scalar::<String>()
            .await
            .is_err()
    );
    assert!(
        runtime
            .query("UPDATE tenancylabcentral.records SET marker = 'denied'")
            .statement()
            .await
            .is_err()
    );
    runtime.close().await;

    let directory = tempfile::tempdir()?;
    let issuer = Authority::new();
    let a = "school-a".parse::<TenantId>()?;
    let b = "school-b".parse::<TenantId>()?;
    for tenant in [&a, &b] {
        issuer.activate(tenant)?;
    }
    let (registry, catalog) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(
                &issuer.verifier(),
                directory.path().join("mysql-registry.sqlite"),
            )
            .await?,
        );
        for tenant in [&a, &b] {
            registry.create(tenant, &TenantMetadata::default()).await?;
        }

        for invalid in [
            b_options.clone().database("tenancylaba"),
            b_options.clone().username("labusera"),
            b_options.clone().database("bad;name"),
            b_options.clone().host("host.example@127.0.0.1"),
            b_options.clone().ssl_mode(SslMode::Prefer),
            b_options.clone().password("fixture-sensitive\0"),
        ] {
            let error = TenantDatabases::mysql_durable(
                registry.clone(),
                flavor,
                [
                    (a.clone(), "a".into(), a_options.clone()),
                    (b.clone(), "b".into(), invalid),
                ],
                limits(2)?,
            )
            .await
            .err()
            .expect("invalid connection should fail");
            assert!(!error.to_string().contains("fixture-sensitive"));
        }
        let bindings = [
            (a.clone(), "a".into(), a_options.clone()),
            (b.clone(), "b".into(), b_options.clone()),
        ];
        assert!(
            TenantDatabases::mysql_durable(registry.clone(), flavor, bindings.clone(), limits(1)?)
                .await
                .is_err()
        );
        let catalog =
            TenantDatabases::mysql_durable(registry.clone(), flavor, bindings, limits(2)?).await?;
        Ok::<_, laravel::Error>((registry, catalog))
    })
    .await??;
    let durable = DurableAuthority::new(issuer.clone(), registry.clone())?;
    let retained = run_durable_tenant(grant(&issuer, &durable, &a).await?, async {
        assert!(catalog.connection("b").is_err());
        let conn = catalog.current()?;
        assert_eq!(
            conn.find::<Record>("records", 1).await?.unwrap().marker,
            "a"
        );
        conn.insert(
            "records",
            [
                ("id".into(), 2i64.into()),
                ("marker".into(), "a' quoted".into()),
            ],
        )
        .await?;
        assert_eq!(
            conn.find::<Record>("records", 2).await?.unwrap().marker,
            "a' quoted"
        );
        assert_eq!(
            conn.update_text("records", 2, "marker", "a updated")
                .await?,
            1
        );
        assert_eq!(conn.delete("records", 2).await?, 1);
        assert!(conn.find::<Record>("records", 2).await?.is_none());
        Ok(conn)
    })
    .await?;
    assert!(retained.find::<Record>("records", 1).await.is_err());

    admin
        .query("ALTER USER 'labusera'@'%' IDENTIFIED BY 'fixture-a-rotated'")
        .unprepared()
        .await?;
    let fresh = run_central(issuer.grant_central()?, async {
        let old = registry.get(&a).await?.unwrap();
        registry.rotate(old.revision()).await?;
        TenantDatabases::mysql_durable(
            registry.clone(),
            flavor,
            [(
                a.clone(),
                "a".into(),
                a_options.clone().password("fixture-a-rotated"),
            )],
            limits(1)?,
        )
        .await
    })
    .await??;
    run_durable_tenant(grant(&issuer, &durable, &a).await?, async {
        assert!(catalog.current().is_err());
        assert!(retained.find::<Record>("records", 1).await.is_err());
        assert_eq!(
            fresh
                .current()?
                .find::<Record>("records", 1)
                .await?
                .unwrap()
                .marker,
            "a"
        );
        Ok(())
    })
    .await?;
    let obsolete_login = native(flavor, a_options)?;
    assert!(
        obsolete_login
            .query("SELECT VERSION()")
            .scalar::<String>()
            .await
            .is_err()
    );

    let (held, ready) = oneshot::channel();
    let (release, finish) = oneshot::channel();
    let holder_grant = grant(&issuer, &durable, &b).await?;
    let contender_grant = grant(&issuer, &durable, &b).await?;
    let (holder, contender) = tokio::join!(
        run_durable_tenant(holder_grant, async {
            catalog
                .current()?
                .transaction(async |conn| {
                    assert_eq!(
                        conn.find::<Record>("records", 1).await?.unwrap().marker,
                        "b"
                    );
                    held.send(()).unwrap();
                    finish.await?;
                    assert_eq!(
                        conn.find::<Record>("records", 1).await?.unwrap().marker,
                        "b"
                    );
                    Ok(())
                })
                .await
        }),
        async {
            ready.await?;
            run_durable_tenant(contender_grant, async {
                assert!(retained.find::<Record>("records", 1).await.is_err());
                let error = catalog
                    .current()?
                    .find::<Record>("records", 1)
                    .await
                    .err()
                    .expect("pool is full");
                assert!(
                    matches!(error.downcast_ref(), Some(db::DatabaseError::PoolTimedOut)),
                    "{error:?}"
                );
                Ok(())
            })
            .await?;
            tokio::time::sleep(Duration::from_secs(2)).await;
            assert_eq!(live_b_connections(&admin).await?, 1);
            release.send(()).unwrap();
            Ok::<_, laravel::Error>(())
        },
    );
    holder?;
    contender?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while live_b_connections(&admin).await? != 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok::<_, laravel::Error>(())
    })
    .await??;
    assert_eq!(
        admin
            .query("SELECT marker FROM tenancylabcentral.records")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("central")
    );
    Ok(())
}

async fn live_b_connections(admin: &Connection) -> laravel::Result<i64> {
    admin
        .query("SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER = 'labuserb'")
        .scalar::<i64>()
        .await?
        .ok_or_else(|| std::io::Error::other("fixture connection count missing").into())
}

#[tokio::test]
async fn offline_provisioning_requires_ownership_and_no_live_sessions() -> laravel::Result<()> {
    use laravel::str::Uuid;
    use rust_tenancy_lab::{
        database::{
            MySqlProvisioner, MySqlProvisioningError, ServerAllocation,
            maintenance::{Change, Migration, Mode, Operation, Seeder, ServerSelection},
        },
        persistent_registry::{DatabaseOperation, DatabaseOutcome, Recorded, RegistryError},
    };
    let flavor = match std::env::var("TENANCY_MYSQL_FLAVOR")?.as_str() {
        "mysql" => MySqlFlavor::MySql,
        "mariadb" => MySqlFlavor::MariaDb,
        _ => return Err(std::io::Error::other("invalid fixture dialect").into()),
    };
    let endpoint = MySqlOptions::new()
        .host("127.0.0.1")
        .port(std::env::var("TENANCY_MYSQL_PORT")?.parse()?)
        .ssl_mode(SslMode::Disable);
    let admin_options = endpoint.clone().password("fixture-admin");
    let admin = native(flavor, admin_options.clone())?;
    let a = "school-a".parse::<TenantId>()?;
    let b = "school-b".parse::<TenantId>()?;
    let c = "school-c".parse::<TenantId>()?;
    let issuer = Authority::new();
    let directory = tempfile::tempdir()?;

    for ddl in [
        "CREATE USER 'ops_partial'@'%' IDENTIFIED BY 'fixture-partial'",
        "GRANT CREATE ON *.* TO 'ops_partial'@'%'",
    ] {
        admin.query(ddl).unprepared().await?;
    }

    run_central(issuer.grant_central()?, async {
        let registry = Arc::new(SqliteRegistry::create_sqlite(
            &issuer.verifier(), directory.path().join("provision.sqlite"),
        ).await?);
        let a_record = registry.create(&a, &TenantMetadata::default()).await?;
        let b_record = registry.create(&b, &TenantMetadata::default()).await?;
        let binding = |tenant: &TenantId, component: &str, runtime_role: &str, opaque: &str| ServerAllocation {
            tenant: tenant.clone(),
            database_component: component.into(),
            runtime_role: runtime_role.into(),
            allocation_id: Uuid::parse_str(opaque).unwrap(),
        };
        let a_binding = || binding(&a, "a", "opslab_a", "11111111-1111-4111-8111-111111111111");
        let b_binding = || binding(&b, "b", "opslab_b", "22222222-2222-4222-8222-222222222222");
        let invalid = binding(&b, "b;bad", "opslab_b", "22222222-2222-4222-8222-222222222222");
        assert!(MySqlProvisioner::new(registry.clone(), flavor, admin_options.clone(),
            "maint_", "_db", [a_binding(), invalid]).is_err());
        let provisioner = MySqlProvisioner::new(registry.clone(), flavor, admin_options.clone(),
            "maint_", "_db", [a_binding(), b_binding()])?;
        provisioner.prepare_runtime_login(a_record.revision()).await?;
        provisioner.prepare_runtime_login(b_record.revision()).await?;
        for sql in [
            "ALTER USER 'opslab_a'@'%' IDENTIFIED BY 'fixture-ops-a'",
            "ALTER USER 'opslab_b'@'%' IDENTIFIED BY 'fixture-ops-b'",
        ] {
            admin.query(sql).unprepared().await?;
        }
        let partial = registry.create(&c, &TenantMetadata::default()).await?;
        let c_binding = || binding(&c, "c", "opslab_c", "cccccccc-cccc-4ccc-8ccc-cccccccccccc");
        let limited = MySqlProvisioner::new(registry.clone(), flavor,
            admin_options.clone().username("ops_partial").password("fixture-partial"),
            "maint_", "_db", [c_binding()])?;
        assert_eq!(limited.create(partial.revision()).await.unwrap_err().downcast_ref(),
            Some(&MySqlProvisioningError::MissingCreateDatabase));
        assert_eq!(admin.query("SELECT COUNT(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME='maint_c_db'").scalar::<i64>().await?, Some(0));
        let retired = registry.retire(partial.revision()).await?;
        let owner_check = MySqlProvisioner::new(registry.clone(), flavor, admin_options.clone(),
            "maint_", "_db", [c_binding()])?;
        assert_eq!(owner_check.delete_retired(retired.revision()).await.unwrap_err().downcast_ref(),
            Some(&MySqlProvisioningError::OwnershipUnverified));
        assert!(provisioner.delete_retired(a_record.revision()).await.is_err());
        registry.install_database_events().await?;
        let create = Uuid::from_u128(1);
        assert_eq!(provisioner.create_recorded(a_record.revision(), create).await?, Recorded::Completed(()));
        assert_eq!(provisioner.create_recorded(a_record.revision(), create).await?, Recorded::AlreadyCompleted);
        assert_eq!(provisioner.create(a_record.revision()).await.unwrap_err().downcast_ref(),
            Some(&MySqlProvisioningError::CreateUnconfirmed));
        provisioner.create(b_record.revision()).await?;

        let migrations = [Migration {
            name: "records",
            up: |tx| Box::pin(async move {
                tx.schema().create("records", |table| {
                    table.big_integer("id").primary();
                    table.string("marker");
                }).await
            }),
            down: |tx| Box::pin(async move { tx.schema().drop("records").await }),
        }];
        let seeders = [Seeder {
            name: "fixture",
            run: |tx| Box::pin(async move {
                tx.query("INSERT INTO records VALUES (1, 'A')").statement().await?;
                Ok(())
            }),
        }];
        let all = provisioner.maintain_selection(ServerSelection::AllActiveAllocations,
            &migrations, &seeders, Operation::Migrate, Mode::Preview).await?;
        assert_eq!(all.iter().map(|report| &report.tenant).collect::<Vec<_>>(), [&a, &b]);

        {
            use rust_tenancy_lab::{database::maintenance::parallel::ServerRun,durable::execution::{FailurePolicy,Outcome}};
            let targets=[b_record.revision().clone(),a_record.revision().clone()];
            assert!(provisioner.dump_schema(a_record.revision(),&migrations).await.is_err());
            provisioner.maintain(a_record.revision(),&migrations,&[],Operation::Migrate,Mode::Apply).await?;
            let dump=provisioner.dump_schema(a_record.revision(),&migrations).await?;
            let mut corrupt=dump.clone();
            corrupt[0]^=1;
            assert!(provisioner.load_schema(b_record.revision(),&migrations,&corrupt,Mode::Apply).await.is_err());
            assert!(!provisioner.load_schema(b_record.revision(),&migrations,&dump,Mode::Preview).await?.applied);
            assert!(provisioner.load_schema(b_record.revision(),&migrations,&dump,Mode::Apply).await?.applied);
            assert!(provisioner.load_schema(b_record.revision(),&migrations,&dump,Mode::Apply).await.is_err());
            assert_eq!(provisioner.dump_schema(b_record.revision(),&migrations).await?,dump);
            assert!(provisioner.compact_schema(&targets[..1],&migrations,&dump,|_|true).await.is_err());
            assert!(provisioner.compact_schema(&targets,&migrations,&corrupt,|_|true).await.is_err());
            assert!(provisioner.compact_schema(&targets,&migrations,&dump,|_|false).await.is_err());
            provisioner.compact_schema(&targets,&migrations,&dump,|reports|reports.len()==2 && reports.iter().all(|r|!r.applied)).await?;
            assert_eq!(provisioner.dump_schema(&targets[0],&migrations).await?,dump);
            for revision in &targets{
                provisioner.maintain(revision,&migrations,&[],Operation::RollbackLast,Mode::ConfirmDestructive).await?;
            }
            let request=|operation|ServerRun{targets:&targets,migrations:&migrations,seeders:&seeders,operation,limit:2,policy:FailurePolicy::Continue};
            assert!(provisioner.maintain_parallel(request(Operation::Migrate),|_|false).await.is_err());
            for operation in [Operation::Migrate,Operation::Fresh,Operation::RollbackLast]{
                let result=provisioner.maintain_parallel(request(operation),|reports|reports.len()==2 && reports.iter().all(|r|!r.applied)).await?;
                assert_eq!(result.len(),2);
                assert!(result.iter().all(|(_,status)|matches!(status,Outcome::Completed(report) if report.applied)));
            }
        }
        assert!(provisioner.maintain_selection(ServerSelection::Selected(&[]),
            &migrations, &seeders, Operation::Migrate, Mode::Apply).await.is_err());
        let applied = provisioner.maintain_selection(ServerSelection::Selected(std::slice::from_ref(a_record.revision())),
            &migrations, &seeders, Operation::Migrate, Mode::Apply).await?;
        assert_eq!(applied[0].changes, [Change::Migrate("records")]);
        assert!(provisioner.maintain(a_record.revision(), &migrations, &seeders, Operation::Migrate, Mode::Apply).await?.changes.is_empty());
        let seeded = provisioner.maintain(a_record.revision(), &migrations, &seeders, Operation::Seed, Mode::Apply).await?;
        assert_eq!(seeded.changes, [Change::Seed("fixture")]);
        assert!(provisioner.maintain(a_record.revision(), &migrations, &seeders, Operation::Seed, Mode::Apply).await?.changes.is_empty());

        assert!(provisioner.maintain(a_record.revision(), &migrations, &seeders, Operation::Fresh, Mode::Apply).await.is_err());
        let fresh = provisioner.maintain(a_record.revision(), &migrations, &seeders, Operation::Fresh, Mode::ConfirmDestructive).await?;
        assert_eq!(fresh.changes, [Change::Rollback("records"), Change::ClearSeedHistory, Change::Migrate("records")]);
        provisioner.maintain(a_record.revision(), &migrations, &seeders, Operation::Seed, Mode::Apply).await?;

        admin.query("CREATE TABLE maint_b_db.records (id BIGINT PRIMARY KEY, marker VARCHAR(40) NOT NULL)").unprepared().await?;
        admin.query("INSERT INTO maint_b_db.records VALUES (1, 'B')").unprepared().await?;
        assert!(provisioner.grant_runtime_tables(a_record.revision(), &["records", "missing_fixture"]).await.is_err());
        assert!(provisioner.grant_runtime_tables(a_record.revision(), &["tenancy_lab_allocation"]).await.is_err());
        let a_options = endpoint.clone().database("maint_a_db").username("opslab_a").password("fixture-ops-a");
        assert!(native(flavor, a_options.clone())?.query("SELECT marker FROM records").scalar::<String>().await.is_err());
        provisioner.grant_runtime_tables(a_record.revision(), &["records"]).await?;
        provisioner.grant_runtime_tables(b_record.revision(), &["records"]).await?;
        admin.query("ALTER USER 'opslab_a'@'%' ACCOUNT UNLOCK").unprepared().await?;
        let a_runtime = native(flavor, a_options.clone())?;
        assert_eq!(a_runtime.query("SELECT marker FROM records").scalar::<String>().await?.as_deref(), Some("A"));
        assert!(a_runtime.query("SELECT marker FROM maint_b_db.records").scalar::<String>().await.is_err());
        assert!(a_runtime.query("SELECT marker FROM tenancy_lab_allocation").scalar::<String>().await.is_err());

        let retired = registry.retire(a_record.revision()).await?;
        let foreign = MySqlProvisioner::new(registry.clone(), flavor, admin_options.clone(),
            "maint_", "_db", [binding(&a, "a", "opslab_a", "33333333-3333-4333-8333-333333333333")])?;
        assert_eq!(foreign.delete_retired(retired.revision()).await.unwrap_err().downcast_ref(),
            Some(&MySqlProvisioningError::OwnershipUnverified));
        assert_eq!(provisioner.delete_retired(retired.revision()).await.unwrap_err().downcast_ref(),
            Some(&RegistryError::DrainPending));
        let locked = native(flavor, a_options)?;
        assert!(locked.query("SELECT VERSION()").scalar::<String>().await.is_err());
        a_runtime.close().await;
        let delete = Uuid::from_u128(2);
        assert_eq!(provisioner.delete_retired_recorded(retired.revision(), delete).await?, Recorded::Completed(()));
        assert_eq!(provisioner.delete_retired_recorded(retired.revision(), delete).await?, Recorded::AlreadyCompleted);
        let events = registry.database_events(&a).await?;
        assert_eq!(events.iter().map(|event| event.operation).collect::<Vec<_>>(), [
            DatabaseOperation::Create,
            DatabaseOperation::CompactHistory,
            DatabaseOperation::Migrate,
            DatabaseOperation::Fresh,
            DatabaseOperation::Rollback,
            DatabaseOperation::Delete,
        ]);
        assert!(events.iter().all(|event| event.outcome == DatabaseOutcome::Succeeded));
        assert_eq!(admin.query("SELECT COUNT(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = 'maint_a_db'").scalar::<i64>().await?, Some(0));
        assert_eq!(admin.query("SELECT marker FROM maint_b_db.records").scalar::<String>().await?.as_deref(), Some("B"));
        let broken = [Migration {
            name: "partial",
            up: |tx| Box::pin(async move {
                tx.query("CREATE TABLE partial (id INTEGER)").statement().await?;
                Ok(())
            }),
            down: |tx| Box::pin(async move {
                tx.schema().drop("partial").await?;
                Err(std::io::Error::other("synthetic failure after implicit commit").into())
            }),
        }];
        provisioner.maintain(b_record.revision(), &broken, &[], Operation::Migrate, Mode::Apply).await?;
        for mode in [Mode::ConfirmDestructive, Mode::Preview, Mode::ConfirmDestructive] {
            let blocked = provisioner.maintain(b_record.revision(), &broken, &[], Operation::Fresh, mode).await.unwrap_err();
            assert_eq!(blocked.downcast_ref(), Some(&MySqlProvisioningError::MaintenanceUnconfirmed));
        }
        let remains = admin.query("SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA = 'maint_b_db' AND TABLE_NAME = 'partial'")
            .scalar::<i64>().await?;
        assert_eq!(remains, Some(0));
        assert_eq!(admin.query("SELECT marker FROM maint_b_db.records").scalar::<String>().await?.as_deref(), Some("B"));
        let retired = registry.retire(b_record.revision()).await?;
        let blocked = provisioner.delete_retired(retired.revision()).await.unwrap_err();
        assert_eq!(blocked.downcast_ref(), Some(&MySqlProvisioningError::MaintenanceUnconfirmed));
        Ok::<_, laravel::Error>(())
    }).await??;
    Ok(())
}
