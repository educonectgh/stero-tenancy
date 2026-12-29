#![cfg(feature = "sqlite")]

use laravel::{
    Application, Result,
    config::{
        Env,
        database::{ConnectionConfig, Database, Source, SqliteOptions},
    },
    db::{Connection, DatabaseManager, Driver},
    testing::MakesConsoleRequests,
};
use rust_tenancy_lab::{
    Authority, TenantId,
    provider::{CentralTenancy, ServerTenancy, Tenancy, TenancyConsoleProvider},
    run_tenant,
};

fn host(
    connection: Option<ConnectionConfig>,
    uids: Vec<u32>,
    tenant: &ConnectionConfig,
) -> Application {
    let tenant = tenant.clone();
    Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(TenancyConsoleProvider::default());
        })
        .with_config(move |config, _| {
            let mut files = vec![];
            let mut servers = vec![];
            if let Source::Sqlite(options) = &tenant.source {
                files.push(("school-a".into(), options.filename.clone()));
            } else {
                servers.push(("school-a".into(), tenant));
            }
            config.set(Tenancy {
                tenants: files,
                permissions: vec![],
            });
            config.set(ServerTenancy { tenants: servers });
            config.set(CentralTenancy {
                connection,
                install_uids: uids,
            });
        })
        .create()
}

fn native(config: ConnectionConfig) -> Result<Connection> {
    DatabaseManager::new(&Database::default(), ".").connect(config)
}

async fn exercise(central: ConnectionConfig, tenant: ConnectionConfig) -> Result<()> {
    let uid = rustix::process::getuid().as_raw();
    let db = native(central.clone())?;
    let other = native(tenant.clone())?;
    other
        .query("CREATE TABLE sentinel (id BIGINT PRIMARY KEY, marker VARCHAR(80))")
        .statement()
        .await?;
    other
        .query("INSERT INTO sentinel VALUES (1, 'tenant')")
        .statement()
        .await?;
    let allowed = host(Some(central.clone()), vec![uid], &tenant);
    allowed.boot().await?;
    allowed.command("list").await.assert_successful();
    for invalid in [
        host(None, vec![uid], &tenant),
        host(Some(central.clone()), vec![], &tenant),
        host(Some(central.clone()), vec![uid.wrapping_add(1)], &tenant),
        host(Some(tenant.clone()), vec![uid], &tenant),
        host(
            Some(central.clone().initialize("SELECT 1")),
            vec![uid],
            &tenant,
        ),
    ] {
        invalid.command("tenancy:install").await.assert_failed();
    }
    let authority = Authority::new();
    let id: TenantId = "school-a".parse()?;
    authority.activate(&id)?;
    let grant = authority.grant_tenant(authority.verifier().snapshot_tenant(&id)?)?;
    run_tenant(grant, async {
        allowed.command("tenancy:install").await.assert_failed();
    })
    .await?;
    assert!(!db.schema().has_table("tenancy_fields").await?);
    assert!(!other.schema().has_table("tenancy_fields").await?);
    for _ in 0..2 {
        allowed.command("tenancy:install").await.assert_successful();
    }
    assert!(
        db.schema()
            .has_column("tenancy_fields", "credential_ref")
            .await?
    );

    // Simulate the previous package-owned layout with a preserved envelope.
    db.schema().drop("tenancy_fields").await?;
    db.schema()
        .create("tenancy_fields", |table| {
            table.binary("tenant_id").length(512).primary();
            table.long_text("attributes").nullable();
        })
        .await?;
    let sql = if db.driver() == Driver::Postgres {
        "INSERT INTO tenancy_fields (tenant_id, attributes) VALUES ($1, $2)"
    } else {
        "INSERT INTO tenancy_fields (tenant_id, attributes) VALUES (?, ?)"
    };
    db.query(sql)
        .bind(id.canonical_bytes())
        .bind("opaque-fixture")
        .statement()
        .await?;
    let unexpected = match db.driver() {
        Driver::Postgres => Some((
            "CREATE RULE unexpected AS ON INSERT TO tenancy_fields DO ALSO NOTHING",
            "DROP RULE unexpected ON tenancy_fields",
        )),
        Driver::MySql | Driver::MariaDb => Some((
            "ALTER TABLE tenancy_fields DROP PRIMARY KEY, ADD PRIMARY KEY (tenant_id(16))",
            "ALTER TABLE tenancy_fields DROP PRIMARY KEY, ADD PRIMARY KEY (tenant_id)",
        )),
        Driver::Sqlite => None,
    };
    if let Some((add, remove)) = unexpected {
        db.query(add).statement().await?;
        allowed.command("tenancy:install").await.assert_failed();
        assert!(
            !db.schema()
                .has_column("tenancy_fields", "credential_ref")
                .await?
        );
        db.query(remove).statement().await?;
    }
    for _ in 0..2 {
        allowed.command("tenancy:install").await.assert_successful();
    }
    assert_eq!(
        db.query("SELECT attributes FROM tenancy_fields WHERE credential_ref IS NULL")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("opaque-fixture")
    );
    db.query("UPDATE tenancy_fields SET credential_ref = 'credential-fixture'")
        .statement()
        .await?;
    allowed.command("tenancy:install").await.assert_successful();
    assert_eq!(
        db.query("SELECT credential_ref FROM tenancy_fields")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("credential-fixture")
    );
    db.schema()
        .alter("tenancy_fields", |table| {
            table.string("unexpected").nullable();
        })
        .await?;
    allowed.command("tenancy:install").await.assert_failed();
    assert!(
        db.schema()
            .has_column("tenancy_fields", "unexpected")
            .await?
    );
    assert_eq!(
        db.query("SELECT attributes FROM tenancy_fields")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("opaque-fixture")
    );
    assert!(!other.schema().has_table("tenancy_fields").await?);
    assert_eq!(
        other
            .query("SELECT marker FROM sentinel")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("tenant")
    );
    db.close().await;
    other.close().await;
    Ok(())
}

#[tokio::test]
async fn configured_sqlite_install() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let central = directory.path().join("central.sqlite");
    let tenant = directory.path().join("tenant.sqlite");
    std::fs::File::create(&central)?;
    std::fs::File::create(&tenant)?;
    let config = ConnectionConfig::sqlite(SqliteOptions::new().filename(&central));
    let tenant_config = ConnectionConfig::sqlite(SqliteOptions::new().filename(&tenant));
    let held = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&central)?;
    held.try_lock()?;
    host(
        Some(config.clone()),
        vec![rustix::process::getuid().as_raw()],
        &tenant_config,
    )
    .command("tenancy:install")
    .await
    .assert_failed();
    drop(held);
    exercise(config, tenant_config).await
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a fresh disposable PostgreSQL fixture"]
async fn configured_postgres_install() -> Result<()> {
    use laravel::config::database::{PostgresOptions, SslMode};
    let options = PostgresOptions::new()
        .host("127.0.0.1")
        .port(std::env::var("TENANCY_POSTGRES_PORT")?.parse()?)
        .username("postgres")
        .password("fixture-admin")
        .database("postgres")
        .ssl_mode(SslMode::Disable);
    let admin = native(ConnectionConfig::postgres(options.clone()))?;
    for sql in [
        "CREATE DATABASE install56_central",
        "CREATE DATABASE install56_tenant",
    ] {
        admin.query(sql).unprepared().await?;
    }
    admin.close().await;
    exercise(
        ConnectionConfig::postgres(options.clone().database("install56_central")),
        ConnectionConfig::postgres(options.database("install56_tenant")),
    )
    .await
}

#[cfg(feature = "mysql")]
#[tokio::test]
#[ignore = "requires a fresh disposable MySQL or MariaDB fixture"]
async fn configured_mysql_install() -> Result<()> {
    use laravel::config::database::{MySqlOptions, SslMode};
    let maria = match std::env::var("TENANCY_MYSQL_FLAVOR")?.as_str() {
        "mysql" => false,
        "mariadb" => true,
        _ => return Err(std::io::Error::other("invalid fixture dialect").into()),
    };
    let connection = |options| {
        if maria {
            ConnectionConfig::mariadb(options)
        } else {
            ConnectionConfig::mysql(options)
        }
    };
    let options = MySqlOptions::new()
        .host("127.0.0.1")
        .port(std::env::var("TENANCY_MYSQL_PORT")?.parse()?)
        .password("fixture-admin")
        .ssl_mode(SslMode::Disable);
    let admin = native(connection(options.clone()))?;
    for sql in [
        "CREATE DATABASE install56_central",
        "CREATE DATABASE install56_tenant",
    ] {
        admin.query(sql).unprepared().await?;
    }
    admin
        .query("CREATE USER 'install56_limited'@'%' IDENTIFIED BY 'fixture-limited'")
        .unprepared()
        .await?;
    admin
        .query("GRANT CREATE, ALTER, SELECT ON install56_central.* TO 'install56_limited'@'%'")
        .unprepared()
        .await?;
    let tenant = connection(options.clone().database("install56_tenant"));
    let limited = connection(
        options
            .clone()
            .database("install56_central")
            .username("install56_limited")
            .password("fixture-limited"),
    );
    host(
        Some(limited),
        vec![rustix::process::getuid().as_raw()],
        &tenant,
    )
    .command("tenancy:install")
    .await
    .assert_failed();
    let central = connection(options.database("install56_central"));
    let probe = native(central.clone())?;
    assert!(!probe.schema().has_table("tenancy_fields").await?);
    probe.close().await;
    admin.close().await;
    exercise(central, tenant).await
}
