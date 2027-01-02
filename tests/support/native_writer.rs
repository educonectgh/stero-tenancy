use laravel::{
    config::database::{ConnectionConfig, Source},
    db::{Connection, Driver},
};

pub fn writer(config: &ConnectionConfig) -> laravel::Result<Option<ConnectionConfig>> {
    match &config.source {
        #[cfg(feature = "sqlite")]
        Source::Sqlite(_) => Ok(None),
        #[cfg(feature = "postgres")]
        Source::Postgres(o) => Ok(Some(ConnectionConfig::postgres(
            o.clone()
                .username("tenancy_writer")
                .password(std::env::var("TENANCY_NATIVE_WRITER_PASSWORD")?),
        ))),
        #[cfg(feature = "mysql")]
        Source::MySql(o) | Source::MariaDb(o) => {
            let w = o
                .clone()
                .username("tenancy_writer")
                .password(std::env::var("TENANCY_NATIVE_WRITER_PASSWORD")?);
            Ok(Some(if matches!(config.source, Source::MySql(_)) {
                ConnectionConfig::mysql(w)
            } else {
                ConnectionConfig::mariadb(w)
            }))
        }
        _ => panic!("unexpected fixture target"),
    }
}

/// Only used with freshly migrated disposable databases.
pub async fn grant(db: &Connection) -> laravel::Result<()> {
    if db.driver() == Driver::Sqlite {
        return Ok(());
    }
    let postgres = db.driver() == Driver::Postgres;
    db.query(if postgres {
        "GRANT SELECT, UPDATE(serial) ON tenancy_meta TO tenancy_writer"
    } else {
        "GRANT SELECT, UPDATE(serial) ON tenancy_meta TO 'tenancy_writer'@'%'"
    })
    .unprepared()
    .await?;
    macro_rules! allow {
        ($table:literal) => {
            if db.schema().has_table($table).await? {
                db.query(if postgres {
                    concat!(
                        "GRANT SELECT,INSERT,UPDATE,DELETE ON ",
                        $table,
                        " TO tenancy_writer"
                    )
                } else {
                    concat!(
                        "GRANT SELECT,INSERT,UPDATE,DELETE ON ",
                        $table,
                        " TO 'tenancy_writer'@'%'"
                    )
                })
                .unprepared()
                .await?;
            }
        };
    }
    allow!("tenancy_queue_dispatches");
    allow!("tenancy_queue_unique");
    allow!("tenancy_queue_steps");
    allow!("tenancy_sync_master");
    allow!("tenancy_sync_links");
    allow!("tenancy_sync_events");
    allow!("tenancy_sync_claims");
    allow!("tenancy_sync_failures");
    if db.schema().has_table("domains").await? {
        let grants = if postgres {
            [
                "GRANT SELECT,INSERT ON tenants TO tenancy_writer",
                "GRANT SELECT,INSERT,UPDATE(tenant_id) ON domains TO tenancy_writer",
            ]
        } else {
            [
                "GRANT SELECT,INSERT ON tenants TO 'tenancy_writer'@'%'",
                "GRANT SELECT,INSERT,UPDATE(tenant_id) ON domains TO 'tenancy_writer'@'%'",
            ]
        };
        for grant in grants {
            db.query(grant).unprepared().await?;
        }
        if postgres {
            db.query("GRANT USAGE ON SEQUENCE domains_id_seq TO tenancy_writer")
                .unprepared()
                .await?;
        }
    }
    allow!("tenancy_revisions");
    allow!("tenancy_domain_order");
    allow!("tenancy_native_leases");
    allow!("tenancy_native_pending");
    allow!("tenancy_native_maintenance");
    allow!("tenancy_native_receipts");
    Ok(())
}
