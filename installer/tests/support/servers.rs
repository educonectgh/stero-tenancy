use super::*;
use laravel::config::database::{MySqlOptions, PostgresOptions, SslMode};
use stero_tenancy::database::{
    MySqlFlavor, NativeMySqlProvisioner, NativePostgresProvisioner, NativeServer, ServerAllocation,
};

pub fn adapter() -> DatabaseAdapter {
    match std::env::var("TENANCY_DRIVER").unwrap().as_str() {
        "postgres" => DatabaseAdapter::Postgres,
        "mysql" => DatabaseAdapter::MySql,
        "mariadb" => DatabaseAdapter::MariaDb,
        _ => panic!("unsupported fixture"),
    }
}
fn port() -> u16 {
    std::env::var("TENANCY_PORT").unwrap().parse().unwrap()
}
fn pg() -> PostgresOptions {
    PostgresOptions::new()
        .host("127.0.0.1")
        .port(port())
        .username("postgres")
        .password("fixture-admin")
        .database("postgres")
        .ssl_mode(SslMode::Disable)
}
fn mysql() -> MySqlOptions {
    MySqlOptions::new()
        .host("127.0.0.1")
        .port(port())
        .password("fixture-admin")
        .ssl_mode(SslMode::Disable)
}
fn connection(name: &str, report: bool) -> ConnectionConfig {
    let role = if name == "school75_b_db" {
        "school75_b"
    } else {
        "school75_a"
    };
    if adapter() == DatabaseAdapter::Postgres {
        let mut options = pg().database(name);
        if report {
            options = options.username(role).password("fixture-report");
        }
        return ConnectionConfig::postgres(options);
    }
    let mut options = mysql().database(name);
    if report {
        options = options.username(role).password("fixture-report");
    }
    if adapter() == DatabaseAdapter::MySql {
        ConnectionConfig::mysql(options)
    } else {
        ConnectionConfig::mariadb(options)
    }
}
#[cfg(test)]
pub async fn second_report() -> Result<ConnectionConfig> {
    let db = admin("school75_b_db")?;
    if adapter() == DatabaseAdapter::Postgres {
        db.query("GRANT SELECT ON public.records TO school75_b")
            .unprepared()
            .await?;
        db.query("ALTER ROLE school75_b LOGIN PASSWORD 'fixture-report'")
            .unprepared()
            .await?;
    } else {
        db.query("GRANT SELECT ON school75_b_db.records TO 'school75_b'@'%'")
            .unprepared()
            .await?;
        db.query("ALTER USER 'school75_b'@'%' IDENTIFIED BY 'fixture-report' ACCOUNT UNLOCK")
            .unprepared()
            .await?;
    }
    db.close().await;
    Ok(connection("school75_b_db", true))
}
pub fn databases() -> [ConnectionConfig; 3] {
    ["school75_central", "school75_a_db", "school75_b_db"].map(|name| connection(name, false))
}
pub fn configure(tenancy: &mut TenancyConfig) -> ConnectionConfig {
    if root().join("reports-ready").exists() {
        tenancy.reports.servers = vec![(A.into(), connection("school75_a_db", true))];
    }
    if adapter() == DatabaseAdapter::Postgres {
        ConnectionConfig::postgres(
            pg().database("school75_central")
                .username("school75_owner")
                .password("fixture-owner"),
        )
    } else {
        let owner = mysql()
            .database("school75_central")
            .username("school75_owner")
            .password("fixture-owner");
        if adapter() == DatabaseAdapter::MySql {
            ConnectionConfig::mysql(owner)
        } else {
            ConnectionConfig::mariadb(owner)
        }
    }
}
pub fn writer(database: &mut Database, settings: &mut TenancyConfig) {
    let writer = if adapter() == DatabaseAdapter::Postgres {
        ConnectionConfig::postgres(
            pg().database("school75_central")
                .username("tenancy_writer")
                .password("fixture-writer"),
        )
    } else {
        let options = mysql()
            .database("school75_central")
            .username("tenancy_writer")
            .password("fixture-writer");
        if adapter() == DatabaseAdapter::MySql {
            ConnectionConfig::mysql(options)
        } else {
            ConnectionConfig::mariadb(options)
        }
    };
    database.add_connection("writer", writer);
    settings.writer_connection = Some("writer".into());
    database.add_connection(
        "maintenance",
        connection(
            if adapter() == DatabaseAdapter::Postgres {
                "postgres"
            } else {
                "mysql"
            },
            false,
        ),
    );
    let control = if root().join("overlap").is_file() {
        "central"
    } else {
        "maintenance"
    };
    settings.migrations.control_connection = Some(control.into());
    settings.database.prefix = "school75_".into();
    settings.database.suffix = "_db".into();
}
pub fn allocation(tenant: &TenantId) -> Result<ServerAllocation> {
    let letter = if *tenant == id(A) {
        "a"
    } else if *tenant == id(B) {
        "b"
    } else {
        return Err(std::io::Error::other("unknown school").into());
    };
    Ok(ServerAllocation {
        tenant: tenant.clone(),
        database_component: letter.into(),
        runtime_role: format!("school75_{letter}"),
        allocation_id: Uuid::from_u128(if letter == "a" { 751 } else { 752 }),
    })
}
pub fn backend(manager: &TenancyManager, tenant: &TenantId) -> Result<NativeServer> {
    let allocation = allocation(tenant)?;
    if adapter() == DatabaseAdapter::Postgres {
        Ok(NativeServer::Postgres(NativePostgresProvisioner::native(
            manager,
            pg(),
            "school75_",
            "_db",
            allocation,
        )?))
    } else {
        let flavor = if adapter() == DatabaseAdapter::MySql {
            MySqlFlavor::MySql
        } else {
            MySqlFlavor::MariaDb
        };
        Ok(NativeServer::MySql(NativeMySqlProvisioner::native(
            manager,
            flavor,
            mysql().database("mysql"),
            "school75_",
            "_db",
            allocation,
        )?))
    }
}
fn admin(name: &str) -> Result<laravel::db::Connection> {
    DatabaseManager::new(&Database::default(), ".").connect(connection(name, false))
}
pub async fn prepare() -> Result<()> {
    let pg = adapter() == DatabaseAdapter::Postgres;
    let db = admin(if pg { "postgres" } else { "mysql" })?;
    db.query("CREATE DATABASE school75_central")
        .unprepared()
        .await?;
    let commands: &[&str] = if pg {
        &[
            "CREATE ROLE tenancy_writer LOGIN PASSWORD 'fixture-writer'",
            "CREATE ROLE school75_owner LOGIN PASSWORD 'fixture-owner'",
            "ALTER DATABASE school75_central OWNER TO school75_owner",
            "CREATE ROLE school75_a NOLOGIN",
            "CREATE ROLE school75_b NOLOGIN",
            "REVOKE ALL ON DATABASE school75_central FROM PUBLIC",
            "GRANT CONNECT ON DATABASE school75_central TO tenancy_writer",
        ]
    } else {
        &[
            "CREATE USER 'tenancy_writer'@'%' IDENTIFIED BY 'fixture-writer'",
            "CREATE USER 'school75_owner'@'%' IDENTIFIED BY 'fixture-owner'",
            "GRANT ALL ON school75_central.* TO 'school75_owner'@'%'",
            "CREATE USER 'school75_a'@'%' ACCOUNT LOCK",
            "CREATE USER 'school75_b'@'%' ACCOUNT LOCK",
        ]
    };
    for &sql in commands {
        db.query(sql).statement().await?;
    }
    db.close().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn grant_writer() -> Result<()> {
    let db = admin("school75_central")?;
    crate::writer_grants::grant(&db).await?;
    db.close().await;
    Ok(())
}
#[tokio::test]
async fn before_migrations() -> Result<()> {
    let db = admin("school75_central")?;
    for table in ["migrations", "tenancy_meta", "tenancy_fields"] {
        assert!(!db.schema().has_table(table).await?);
    }
    db.close().await;
    Ok(())
}
#[tokio::test]
async fn enable_report() -> Result<()> {
    let db = admin("school75_a_db")?;
    if adapter() == DatabaseAdapter::Postgres {
        db.query("GRANT SELECT ON public.records TO school75_a")
            .unprepared()
            .await?;
        db.query("ALTER ROLE school75_a LOGIN PASSWORD 'fixture-report'")
            .unprepared()
            .await?;
    } else {
        db.query("GRANT SELECT ON school75_a_db.records TO 'school75_a'@'%'")
            .unprepared()
            .await?;
        db.query("ALTER USER 'school75_a'@'%' IDENTIFIED BY 'fixture-report' ACCOUNT UNLOCK")
            .unprepared()
            .await?;
    }
    db.close().await;
    std::fs::write(root().join("reports-ready"), [])?;
    Ok(())
}
