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
    host_with_env(connection, uids, tenant, Env::default())
}

fn host_with_env(
    connection: Option<ConnectionConfig>,
    uids: Vec<u32>,
    tenant: &ConnectionConfig,
    env: Env,
) -> Application {
    let tenant = tenant.clone();
    Application::configure()
        .replace_env(env)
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

#[tokio::test]
async fn laravel_default_sqlite_url_install_is_existing_file_only() -> Result<()> {
    let root = tempfile::tempdir()?;
    let central = root.path().join("central.sqlite");
    let tenant = root.path().join("tenant.sqlite");
    let missing = root.path().join("missing.sqlite");
    std::fs::File::create(&central)?;
    std::fs::File::create(&tenant)?;
    let uid = rustix::process::getuid().as_raw();
    let tenant_config = ConnectionConfig::sqlite(SqliteOptions::new().filename(&tenant));
    let environment = |path: &std::path::Path| {
        let url = format!("sqlite://{}?mode=rwc", path.display());
        Env::from_iter([("DB_CONNECTION", "sqlite"), ("DATABASE_URL", url.as_str())])
    };
    let application = host_with_env(None, vec![uid], &tenant_config, environment(&central));
    application.boot().await?;
    application.command("list").await.assert_successful();
    assert_eq!(std::fs::metadata(&central)?.len(), 0);
    for path in [&tenant, &missing] {
        host_with_env(None, vec![uid], &tenant_config, environment(path))
            .command("tenancy:install")
            .await
            .assert_failed();
    }
    assert!(!missing.exists());
    assert_eq!(std::fs::metadata(&tenant)?.len(), 0);
    host_with_env(None, vec![], &tenant_config, environment(&central))
        .command("tenancy:install")
        .await
        .assert_failed();
    // Root may legitimately bypass mode-bit restrictions; exercise actual
    // effective credentials when running as a non-root fixture operator.
    if uid != 0 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&central, std::fs::Permissions::from_mode(0o400))?;
        let denied = host_with_env(None, vec![uid], &tenant_config, environment(&central))
            .command("tenancy:install")
            .await;
        std::fs::set_permissions(&central, std::fs::Permissions::from_mode(0o600))?;
        denied.assert_failed();
        assert!(denied.error_output().contains("read/write access"));
        assert_eq!(std::fs::metadata(&central)?.len(), 0);
    }
    for _ in 0..2 {
        application
            .command("tenancy:install")
            .await
            .assert_successful();
    }
    let probe = native(ConnectionConfig::sqlite(
        SqliteOptions::new().filename(&central),
    ))?;
    assert!(
        probe
            .schema()
            .has_column("tenancy_fields", "credential_ref")
            .await?
    );
    probe.close().await;
    assert_eq!(std::fs::metadata(&tenant)?.len(), 0);
    Ok(())
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires a fresh disposable PostgreSQL fixture"]
async fn central_only_url_login_does_not_require_createdb() -> Result<()> {
    use laravel::config::database::{PostgresOptions, SslMode};
    let port = std::env::var("TENANCY_POSTGRES_PORT")?.parse::<u16>()?;
    let options = PostgresOptions::new()
        .host("127.0.0.1")
        .port(port)
        .username("postgres")
        .password("fixture-admin")
        .database("postgres")
        .ssl_mode(SslMode::Disable);
    let admin = native(ConnectionConfig::postgres(options.clone()))?;
    for sql in [
        "CREATE ROLE install70_login LOGIN NOCREATEDB PASSWORD 'fixture-install70'",
        "CREATE DATABASE install70_central",
        "CREATE DATABASE install70_tenant",
    ] {
        admin.query(sql).unprepared().await?;
    }
    let probe = native(ConnectionConfig::postgres(
        options.clone().database("install70_central"),
    ))?;
    for sql in [
        "REVOKE CREATE ON SCHEMA public FROM PUBLIC",
        "GRANT USAGE ON SCHEMA public TO install70_login",
    ] {
        probe.query(sql).unprepared().await?;
    }
    let tenant = ConnectionConfig::postgres(options.database("install70_tenant"));
    let url = format!(
        "postgres://install70_login:fixture-install70@127.0.0.1:{port}/install70_central?sslmode=disable"
    );
    let env = || {
        Env::from_iter([
            ("DB_CONNECTION", "postgres"),
            ("DATABASE_URL", url.as_str()),
        ])
    };
    let uid = rustix::process::getuid().as_raw();
    let app = host_with_env(None, vec![uid], &tenant, env());
    app.boot().await?;
    app.command("list").await.assert_successful();
    let result = app.command("tenancy:install").await;
    result.assert_failed();
    assert!(result.error_output().contains("requires CREATE"));
    assert!(!result.error_output().contains("fixture-install70"));
    assert!(!probe.schema().has_table("tenancy_fields").await?);
    probe
        .query("GRANT CREATE ON SCHEMA public TO install70_login")
        .unprepared()
        .await?;
    for _ in 0..2 {
        host_with_env(None, vec![uid], &tenant, env())
            .command("tenancy:install")
            .await
            .assert_successful();
    }
    assert!(
        probe
            .schema()
            .has_column("tenancy_fields", "credential_ref")
            .await?
    );
    // A completed layout does not require CREATE on the schema.
    probe
        .query("REVOKE CREATE ON SCHEMA public FROM install70_login")
        .unprepared()
        .await?;
    probe
        .query("ALTER TABLE tenancy_fields OWNER TO postgres")
        .unprepared()
        .await?;
    probe
        .query("GRANT SELECT ON tenancy_fields TO install70_login")
        .unprepared()
        .await?;
    host_with_env(None, vec![uid], &tenant, env())
        .command("tenancy:install")
        .await
        .assert_successful();
    probe
        .query("ALTER TABLE tenancy_fields DROP COLUMN credential_ref")
        .unprepared()
        .await?;
    let denied = host_with_env(None, vec![uid], &tenant, env())
        .command("tenancy:install")
        .await;
    denied.assert_failed();
    assert!(denied.error_output().contains("own the existing"));
    assert!(
        !probe
            .schema()
            .has_column("tenancy_fields", "credential_ref")
            .await?
    );
    let other = native(tenant)?;
    assert!(!other.schema().has_table("tenancy_fields").await?);
    other.close().await;
    probe.close().await;
    admin.close().await;
    Ok(())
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
    admin
        .query("GRANT TRIGGER ON install56_central.* TO 'install56_limited'@'%'")
        .unprepared()
        .await?;
    let scheme = if maria { "mariadb" } else { "mysql" };
    let port = std::env::var("TENANCY_MYSQL_PORT")?;
    let url = format!(
        "{scheme}://install56_limited:fixture-limited@127.0.0.1:{port}/install56_central?sslmode=disable"
    );
    let env = || Env::from_iter([("DB_CONNECTION", scheme), ("DATABASE_URL", url.as_str())]);
    let uid = rustix::process::getuid().as_raw();
    let app = host_with_env(None, vec![uid], &tenant, env());
    app.boot().await?;
    app.command("list").await.assert_successful();
    let denied = app.command("tenancy:install").await;
    denied.assert_failed();
    assert!(denied.error_output().contains("INSERT"));
    assert!(!probe.schema().has_table("tenancy_fields").await?);
    admin
        .query("GRANT INSERT ON install56_central.* TO 'install56_limited'@'%'")
        .unprepared()
        .await?;
    if !maria {
        for sql in [
            "SET GLOBAL partial_revokes = ON",
            "REVOKE ALTER ON install56_central.* FROM 'install56_limited'@'%'",
            "GRANT ALTER ON *.* TO 'install56_limited'@'%'",
            "REVOKE ALTER ON install56_central.* FROM 'install56_limited'@'%'",
        ] {
            admin.query(sql).unprepared().await?;
        }
        let denied = host_with_env(None, vec![uid], &tenant, env())
            .command("tenancy:install")
            .await;
        denied.assert_failed();
        assert!(denied.error_output().contains("ALTER"));
        assert!(!probe.schema().has_table("tenancy_fields").await?);
        for sql in [
            "REVOKE ALTER ON *.* FROM 'install56_limited'@'%'",
            "SET GLOBAL partial_revokes = OFF",
            "GRANT ALTER ON install56_central.* TO 'install56_limited'@'%'",
        ] {
            admin.query(sql).unprepared().await?;
        }
    }
    host_with_env(None, vec![uid], &tenant, env())
        .command("tenancy:install")
        .await
        .assert_successful();
    assert!(
        probe
            .schema()
            .has_column("tenancy_fields", "credential_ref")
            .await?
    );
    probe.schema().drop("tenancy_fields").await?;
    probe.close().await;
    admin.close().await;
    exercise(central, tenant).await
}
