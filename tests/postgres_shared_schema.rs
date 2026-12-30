use std::sync::Arc;

use laravel::{
    config::database::{ConnectionConfig, Database, PostgresOptions, SslMode},
    db::{self, Connection, DatabaseManager},
};
use rust_tenancy_lab::{
    Authority, ScopeError, TenantId,
    database::{SharedPostgresDatabases, SharedSchema, SharedTable},
    durable::{DurableAuthority, DurableTenantGrant, run_durable_tenant},
    persistent_registry::{SqliteRegistry, TenantMetadata},
    run_central,
};
use tokio::sync::Barrier;

#[derive(db::FromRow)]
struct Marker {
    marker: String,
}

#[derive(db::FromRow)]
struct Child {
    id: i64,
    parent_id: i64,
    marker: String,
}

fn native(options: PostgresOptions) -> laravel::Result<Connection> {
    let manager = DatabaseManager::new(&Database::default(), ".");
    let mut config = ConnectionConfig::postgres(options);
    config.max_connections = 1;
    manager.add_connection("inspect", config);
    manager.connection("inspect")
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

fn schema() -> laravel::Result<SharedSchema> {
    SharedSchema::new([
        SharedTable::direct("shared_parents", "account_role"),
        SharedTable::child(
            "shared_children",
            "scope_role",
            "shared_parents",
            "parent_id",
        ),
        SharedTable::child(
            "shared_broken_children",
            "scope_role",
            "shared_parents",
            "parent_id",
        ),
        SharedTable::direct("shared_unpoliced", "account_role"),
        SharedTable::global_read_only("shared_global"),
    ])
}

#[test]
fn ownership_manifest_rejects_unrelated_and_cyclic_declarations() {
    assert!(SharedSchema::new([SharedTable::direct("unsafe;sql", "owner")]).is_err());
    assert!(SharedSchema::new([SharedTable::direct("records", "id")]).is_err());
    assert!(
        SharedSchema::new([
            SharedTable::direct("records", "owner"),
            SharedTable::global_read_only("records"),
        ])
        .is_err()
    );
    assert!(
        SharedSchema::new([SharedTable::child("child", "owner", "absent", "parent_id")]).is_err()
    );
    assert!(
        SharedSchema::new([
            SharedTable::global_read_only("parent"),
            SharedTable::child("child", "owner", "parent", "parent_id"),
        ])
        .is_err()
    );
    assert!(
        SharedSchema::new([
            SharedTable::child("a", "owner", "b", "parent_id"),
            SharedTable::child("b", "owner", "a", "parent_id"),
        ])
        .is_err()
    );
    assert!(SharedSchema::new([SharedTable::child("a", "owner", "a", "parent_id")]).is_err());
}

#[tokio::test]
async fn generated_policies_and_checked_models_cover_shared_schema() -> laravel::Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(120), exercise()).await?
}

async fn exercise() -> laravel::Result<()> {
    let port = std::env::var("TENANCY_POSTGRES_PORT")?.parse()?;
    let a = TenantId::custom("source_a", "school")?;
    let b = TenantId::custom("source_b", "school")?;
    let options_a = PostgresOptions::new()
        .host("127.0.0.1")
        .port(port)
        .username("shared_a_user")
        .password("shared-fixture-a")
        .database("tenancy_shared")
        .ssl_mode(SslMode::Disable);
    let options_b = options_a
        .clone()
        .username("shared_b_user")
        .password("shared-fixture-b");
    let admin = native(
        options_a
            .clone()
            .username("postgres")
            .password("fixture-admin"),
    )?;
    let raw_a = native(options_a.clone())?;
    let raw_b = native(options_b.clone())?;

    // Generate and apply the actual validated DDL, on the disposable service
    // only. Never expose a provisioning connection through the runtime catalog.
    let manifest = schema()?;
    let statements = manifest.policy_statements();
    assert_eq!(statements.len(), 16);
    assert!(!statements.iter().any(|sql| sql.contains("shared_global")));
    use laravel::testing::MakesConsoleRequests;
    use rust_tenancy_lab::durable::console::{FleetCommand, FleetConsole, Operator};
    struct Admin;
    impl Operator for Admin {
        fn permit(&self, name: &str, _: &[String], id: Option<&TenantId>) -> bool {
            name == "rls" && id.is_none()
        }
        fn invoke(
            &self,
            _: String,
            _: Vec<String>,
        ) -> std::pin::Pin<
            Box<
                dyn Future<
                        Output = laravel::Result<rust_tenancy_lab::durable::console::CommandOutput>,
                    > + Send,
            >,
        > {
            panic!("unexpected dispatch")
        }
    }
    let admin_dir = tempfile::tempdir()?;
    let issuer = Authority::new();
    let registry = run_central(
        issuer.grant_central()?,
        SqliteRegistry::create_sqlite(&issuer.verifier(), admin_dir.path().join("registry")),
    )
    .await??;
    let service = FleetConsole::new(
        DurableAuthority::new(issuer, Arc::new(registry))?,
        Arc::new(Admin),
    )
    .with_rls(admin.clone(), &manifest);
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |s| {
            s.instance(service);
        })
        .with_commands(|cmd, _| {
            cmd.add::<FleetCommand>();
        })
        .create();
    app.command("tenancy:fleet rls --all -- --confirm")
        .await
        .assert_failed();
    app.command("tenancy:fleet rls --central -- --preview")
        .await
        .assert_successful()
        .assert_output_contains("16 policy statements");
    app.command("tenancy:fleet rls --central -- --confirm")
        .await
        .assert_successful();
    admin
        .transaction(async |_| {
            admin
                .query("DROP POLICY tenancy_admission ON public.shared_unpoliced")
                .statement()
                .await?;
            admin
                .query("DROP POLICY tenancy_boundary ON public.shared_unpoliced")
                .statement()
                .await?;
            // A broad permissive policy cannot waive the restrictive boundary.
            admin
                .query("CREATE POLICY extra_permissive ON public.shared_parents FOR ALL USING (true) WITH CHECK (true)")
                .statement()
                .await?;
            Ok(())
        })
        .await?;

    let directory = tempfile::tempdir()?;
    let issuer = Authority::new();
    issuer.activate(&a)?;
    issuer.activate(&b)?;
    let (registry, catalog) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(
                &issuer.verifier(),
                directory.path().join("registry.sqlite"),
            )
            .await?,
        );
        for tenant in [&a, &b] {
            registry.create(tenant, &TenantMetadata::default()).await?;
        }
        let catalog = SharedPostgresDatabases::with_schema(
            registry.clone(),
            [
                (a.clone(), "a".into(), options_a.clone()),
                (b.clone(), "b".into(), options_b.clone()),
            ],
            manifest,
        )
        .await?;
        assert!(catalog.current().is_err());
        Ok::<_, laravel::Error>((registry, Arc::new(catalog)))
    })
    .await??;
    let durable = DurableAuthority::new(issuer.clone(), registry.clone())?;

    let seed = async |tenant: &TenantId, marker: &str, other_id: i64| {
        run_durable_tenant(grant(&issuer, &durable, tenant).await?, async {
            let connection = catalog.current()?;
            assert_eq!(
                connection
                    .insert(
                        "shared_parents",
                        1,
                        None,
                        None,
                        &[("name", "same".into()), ("marker", marker.into())],
                    )
                    .await?,
                1
            );
            connection
                .insert(
                    "shared_parents",
                    other_id,
                    None,
                    None,
                    &[("name", marker.into()), ("marker", marker.into())],
                )
                .await?;
            assert_eq!(
                connection
                    .insert(
                        "shared_children",
                        1,
                        None,
                        Some(1),
                        &[("marker", marker.into())]
                    )
                    .await?,
                1
            );
            assert_eq!(
                connection
                    .find::<Child>("shared_children", 1)
                    .await?
                    .unwrap()
                    .marker,
                marker
            );
            assert!(
                connection
                    .insert("shared_parents", 99, Some("other_role"), None, &[])
                    .await
                    .is_err()
            );
            assert!(
                connection
                    .update_text("shared_parents", 1, "account_role", "other_role")
                    .await
                    .is_err()
            );
            assert!(
                connection
                    .upsert(
                        "shared_parents",
                        1,
                        Some("other_role"),
                        &[("marker", "bad".into())],
                    )
                    .await
                    .is_err()
            );
            assert_eq!(
                connection
                    .find_global::<Marker>("shared_global", 1)
                    .await?
                    .unwrap()
                    .marker,
                "public lookup"
            );
            assert!(connection.find::<Marker>("shared_global", 1).await.is_err());
            assert!(
                connection
                    .find_global::<Marker>("shared_parents", 1)
                    .await
                    .is_err()
            );
            assert!(
                connection
                    .update_text("shared_global", 1, "marker", "bad")
                    .await
                    .is_err()
            );
            Ok(connection)
        })
        .await
    };
    let (handle_a, handle_b) = tokio::try_join!(seed(&a, "A", 2), seed(&b, "B", 3))?;

    run_durable_tenant(grant(&issuer, &durable, &a).await?, async {
        assert!(handle_b.find::<Marker>("shared_parents", 1).await.is_err());
        assert!(handle_a.exists_id("shared_parents", 2).await.is_err());
        let handle_a = catalog.current()?;
        assert!(!handle_a.exists_id("shared_parents", 3).await?);
        assert!(handle_a.exists_id("shared_parents", 2).await?);
        assert!(
            !handle_a
                .is_unique_text("shared_parents", "name", "same", None)
                .await?
        );
        assert!(
            handle_a
                .is_unique_text("shared_parents", "name", "same", Some(1))
                .await?
        );
        assert!(
            handle_a
                .is_unique_text("shared_parents", "name", "B", None)
                .await?
        );
        let joined = handle_a
            .children_for::<Child>("shared_parents", "shared_children", &[1, 2, 3])
            .await?;
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].id, 1);
        assert_eq!(joined[0].parent_id, 1);
        assert_eq!(joined[0].marker, "A");
        assert!(
            handle_a
                .children_for::<Child>("shared_parents", "shared_children", &[])
                .await?
                .is_empty()
        );
        assert!(
            handle_a
                .children_for::<Child>("shared_unpoliced", "shared_children", &[1])
                .await
                .is_err()
        );
        assert_eq!(
            handle_a
                .upsert(
                    "shared_parents",
                    1,
                    Some("shared_a_user"),
                    &[("name", "same".into()), ("marker", "A-updated".into())],
                )
                .await?,
            1
        );
        assert!(
            handle_a
                .update_fields("shared_children", 1, &[("parent_id", 3_i64.into())])
                .await
                .is_err()
        );
        assert_eq!(handle_a.delete("shared_parents", 2).await?, 1);
        assert!(!handle_a.exists_id("shared_parents", 2).await?);
        Ok(())
    })
    .await?;

    run_durable_tenant(grant(&issuer, &durable, &b).await?, async {
        let handle_b = catalog.current()?;
        assert_eq!(
            handle_b
                .find::<Marker>("shared_parents", 1)
                .await?
                .unwrap()
                .marker,
            "B"
        );
        assert!(handle_b.exists_id("shared_parents", 3).await?);
        assert_eq!(
            handle_b
                .children_for::<Child>("shared_parents", "shared_children", &[1, 3])
                .await?
                .len(),
            1
        );
        Ok(())
    })
    .await?;

    // Raw runtime-role controls exercise generated policies, not just filters.
    assert_eq!(
        raw_a
            .query("SELECT count(*) FROM public.shared_parents")
            .scalar::<i64>()
            .await?,
        Some(0)
    );
    raw_a
        .transaction(async |_| {
            raw_a
                .query("SET LOCAL tenancy.tenant_role = 'shared_b_user'")
                .statement()
                .await?;
            assert_eq!(
                raw_a
                    .query("SELECT count(*) FROM public.shared_parents")
                    .scalar::<i64>()
                    .await?,
                Some(0)
            );
            Ok(())
        })
        .await?;
    for sql in [
        "INSERT INTO public.shared_children VALUES ('shared_a_user', 8, 3, 'wrong parent')",
        "INSERT INTO public.shared_children VALUES ('shared_a_user', 9, 999, 'orphan')",
        "UPDATE public.shared_children SET scope_role = 'shared_b_user' WHERE id = 1",
    ] {
        assert!(
            raw_a
                .transaction(async |_| {
                    raw_a
                        .query("SET LOCAL tenancy.tenant_role = 'shared_a_user'")
                        .statement()
                        .await?;
                    raw_a.query(sql).statement().await?;
                    Ok(())
                })
                .await
                .is_err()
        );
    }
    // The FK also denies orphan writes by the fixture administrator.
    assert!(
        admin
            .query("INSERT INTO public.shared_children VALUES ('shared_a_user', 10, 3, 'orphan')")
            .statement()
            .await
            .is_err()
    );
    assert!(
        raw_b
            .query("UPDATE public.shared_global SET marker = 'bad' WHERE id = 1")
            .statement()
            .await
            .is_err()
    );
    assert_eq!(
        raw_b
            .query("SELECT marker FROM public.shared_global WHERE id = 1")
            .scalar::<String>()
            .await?
            .as_deref(),
        Some("public lookup")
    );

    // Two requests both validate the same new name before writing. The
    // database's composite unique key, not advisory validation, arbitrates.
    let barrier = Barrier::new(2);
    let race = async |id| {
        run_durable_tenant(grant(&issuer, &durable, &a).await?, async {
            let connection = catalog.current()?;
            assert!(
                connection
                    .is_unique_text("shared_parents", "name", "race", None)
                    .await?
            );
            barrier.wait().await;
            connection
                .insert(
                    "shared_parents",
                    id,
                    None,
                    None,
                    &[("name", "race".into()), ("marker", "race".into())],
                )
                .await
        })
        .await
    };
    let (first, second) = tokio::join!(race(90), race(91));
    assert_ne!(first.is_ok(), second.is_ok());
    raw_a
        .transaction(async |_| {
            raw_a
                .query("SET LOCAL tenancy.tenant_role = 'shared_a_user'")
                .statement()
                .await?;
            assert_eq!(
                raw_a
                    .query("SELECT count(*) FROM public.shared_parents WHERE name = 'race'")
                    .scalar::<i64>()
                    .await?,
                Some(1)
            );
            Ok(())
        })
        .await?;

    // Keep expected native verification failures last (leases quarantine on
    // failure). Neither a missing generated policy nor a missing composite
    // foreign key may be interpreted as an empty successful scoped query.
    for table in ["shared_unpoliced", "shared_broken_children"] {
        let rejected = run_durable_tenant(grant(&issuer, &durable, &b).await?, async {
            catalog.current()?.find::<Marker>(table, 1).await
        })
        .await;
        assert_eq!(
            rejected
                .err()
                .expect("invalid schema must fail closed")
                .downcast_ref::<ScopeError>(),
            Some(&ScopeError::Conflict)
        );
    }
    Ok(())
}
