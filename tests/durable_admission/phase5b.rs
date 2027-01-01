use super::*;
use std::time::Duration;
use stero_tenancy::require_central;

#[tokio::test]
async fn ops_08_optional_workflow_retry_and_stale_resume() -> laravel::Result<()> {
    let f = Fixture::new().await;
    let issuer = f.first.authority();
    run_central(f.first.issuer.grant_central()?, async {
        let mut workflow = issuer.workflow(f.ids.to_vec(), |_| true).await?;
        assert!(
            workflow
                .resume(
                    &issuer,
                    |_| true,
                    |id| async move {
                        assert_eq!(id, current_tenant()?);
                        if id.as_str() == "school-b" {
                            return Err(ScopeError::Conflict.into());
                        }
                        Ok(())
                    }
                )
                .await
                .is_err()
        );
        assert_eq!(
            workflow
                .resume(
                    &issuer,
                    |_| true,
                    |id| async move {
                        assert_eq!(id.as_str(), "school-b");
                        Ok(())
                    }
                )
                .await?,
            1
        );
        assert_eq!(
            workflow
                .resume(&issuer, |_| true, |_| async { Ok(()) })
                .await?,
            0
        );
        let mut stale = issuer.workflow(f.ids.to_vec(), |_| true).await?;
        let row = f.first.registry.get(&f.ids[0]).await?.unwrap();
        f.first.registry.rotate(row.revision()).await?;
        assert!(
            stale
                .resume(&issuer, |_| true, |_| async { Ok(()) })
                .await
                .is_err()
        );
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn db_29_schema_load_and_compaction() -> laravel::Result<()> {
    use stero_tenancy::database::maintenance::{Migration, Operation::*};
    let fixture = Fixture::new().await;
    let node = &fixture.first;
    for (_, _, path) in &fixture.mappings {
        let conn = fixture_connection(path)?;
        conn.query("DROP TABLE children").statement().await?;
        conn.query("DROP TABLE records").statement().await?;
        conn.close().await;
    }
    let catalog = node.catalog(&fixture.mappings).await;
    let steps = [Migration {
        name: "extra",
        up: |tx| {
            Box::pin(async move {
                tx.query("CREATE TABLE extra(id INTEGER)")
                    .statement()
                    .await?;
                Ok(())
            })
        },
        down: |tx| {
            Box::pin(async move {
                tx.query("DROP TABLE extra").statement().await?;
                Ok(())
            })
        },
    }];
    run_central(node.issuer.grant_central()?, async {
        let [a, b] = &fixture.ids;
        catalog
            .preview_fleet(std::slice::from_ref(a), &steps, Migrate)
            .await?
            .confirm(1, Stop, |_, _| true)
            .await?;
        let bytes = catalog.dump_sqlite(a, &steps).await?;
        assert!(
            catalog
                .compact_sqlite(&steps, &bytes, |_| true)
                .await
                .is_err()
        );
        let data = std::str::from_utf8(&bytes)?;
        for bad in [
            data.replace("sqlite-", "mysql-"),
            data.replace("INTEGER", "TEXT"),
            "bad".into(),
        ] {
            assert!(
                catalog
                    .load_sqlite(b, &steps, bad.as_bytes())
                    .await
                    .is_err()
            );
        }
        catalog.load_sqlite(b, &steps, &bytes).await?;
        assert!(catalog.load_sqlite(b, &steps, &bytes).await.is_err());
        node.registry.install_lifecycle().await?;
        let conn = fixture_connection(&fixture.directory.path().join("central.sqlite"))?;
        conn.query("INSERT INTO tenancy_pools(name,binding) VALUES('fixture','fixture')")
            .statement()
            .await?;
        conn.query(
            "INSERT INTO tenancy_slots(identity,pool,stage,created,changed,profile)
            VALUES(?,'fixture','ready',1,1,'{}')",
        )
        .bind(TenantId::from_key(&17_i64)?.canonical_bytes())
        .statement()
        .await?;
        assert!(
            catalog
                .compact_sqlite(&steps, &bytes, |_| true)
                .await
                .is_err()
        );
        for (_, _, path) in &fixture.mappings {
            assert_eq!(
                fixture_connection(path)?
                    .query("SELECT COUNT(*) FROM tenancy_lab_maintenance WHERE kind=2")
                    .scalar::<i64>()
                    .await?,
                Some(0)
            );
        }
        conn.query("DELETE FROM tenancy_slots WHERE pool='fixture'")
            .statement()
            .await?;
        conn.close().await;
        assert!(
            catalog
                .compact_sqlite(&steps, &bytes, |_| false)
                .await
                .is_err()
        );
        catalog
            .compact_sqlite(&steps, &bytes, |ids| ids == fixture.ids)
            .await?;
        assert_eq!(catalog.dump_sqlite(b, &steps).await?, bytes);
        let reports = catalog
            .preview_fleet(&fixture.ids, &steps, RollbackLast)
            .await?
            .confirm(2, Stop, |_, _| true)
            .await?;
        assert!(
            reports
                .iter()
                .all(|(_, status)| matches!(status, Completed(_)))
        );
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn db_28_partial_failure_and_retry() -> laravel::Result<()> {
    use stero_tenancy::database::maintenance::{Migration, Operation::*};
    use stero_tenancy::events::{DatabaseMigrated, MigratingDatabase};
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let proposals = log.clone();
    let confirmations = log.clone();
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events(move |events, _| {
            events.listen(move |event: Event<MigratingDatabase>| {
                let log = proposals.clone();
                async move { log.lock().unwrap().push(("before", event.tenant.clone())) }
            });
            events.listen(move |event: Event<DatabaseMigrated>| {
                let log = confirmations.clone();
                async move { log.lock().unwrap().push(("after", event.tenant.clone())) }
            });
        })
        .create();
    let fixture = Fixture::new().await;
    let node = &fixture.first;
    let catalog = node.catalog(&fixture.mappings).await;
    let veto = Arc::new(std::sync::Mutex::new(Vec::new()));
    let veto_completions = Arc::new(std::sync::Mutex::new(Vec::new()));
    let veto_app = Application::configure()
        .replace_env(Env::default())
        .with_events({
            let veto = veto.clone();
            let completions = veto_completions.clone();
            move |events, _| {
                events.listen(move |event: Event<MigratingDatabase>| {
                    let veto = veto.clone();
                    async move {
                        veto.lock().unwrap().push(event.tenant.clone());
                        Err::<(), laravel::Error>(std::io::Error::other("reject target").into())
                    }
                });
                events.listen(move |event: Event<DatabaseMigrated>| {
                    let log = completions.clone();
                    async move {
                        log.lock().unwrap().push(event.tenant.clone());
                    }
                });
            }
        })
        .create();
    let steps = [Migration {
        name: "extra",
        up: |tx| {
            Box::pin(async move {
                tx.query("CREATE TABLE extra(id INTEGER)")
                    .statement()
                    .await?;
                Ok(())
            })
        },
        down: |tx| {
            Box::pin(async move {
                tx.query("DROP TABLE extra").statement().await?;
                Ok(())
            })
        },
    }];
    run_central(node.issuer.grant_central()?, async {
        let ids = &fixture.ids;
        veto_app
            .scope(async || {
                for targets in [&ids[..1], &ids[..]] {
                    let outcomes = catalog
                        .preview_fleet(targets, &steps, Migrate)
                        .await?
                        .confirm(1, Stop, |_, _| true)
                        .await?;
                    assert_eq!(outcomes.len(), targets.len());
                    assert!(matches!(outcomes[0].1, Failed));
                    assert!(
                        outcomes[1..]
                            .iter()
                            .all(|(_, outcome)| matches!(outcome, Skipped))
                    );
                }
                for id in ids {
                    assert!(node.registry.database_events(id).await?.is_empty());
                }
                for (_, _, path) in &fixture.mappings {
                    let untouched = fixture_connection(path)?;
                    assert!(!untouched.schema().has_table("extra").await?);
                    untouched.close().await;
                }
                assert_eq!(*veto.lock().unwrap(), [ids[0].clone(), ids[0].clone()]);
                assert!(veto_completions.lock().unwrap().is_empty());
                Ok::<_, laravel::Error>(())
            })
            .await?;
        let blocker = fixture_connection(&fixture.mappings[0].2)?;
        blocker
            .query("CREATE TABLE extra(id INTEGER)")
            .statement()
            .await?;
        for cap in [0, 33] {
            assert!(
                catalog
                    .preview_fleet(ids, &steps, Migrate)
                    .await?
                    .confirm(cap, Continue, |_, _| true)
                    .await
                    .is_err()
            );
        }
        let stopped = app
            .scope(async || {
                catalog
                    .preview_fleet(ids, &steps, Migrate)
                    .await?
                    .confirm(1, Stop, |_, _| true)
                    .await
            })
            .await?;
        assert!(matches!(stopped[1].1, Skipped));
        assert_eq!(
            std::mem::take(&mut *log.lock().unwrap()),
            [("before", ids[0].clone())]
        );
        let result = app
            .scope(async || {
                catalog
                    .preview_fleet(ids, &steps, Migrate)
                    .await?
                    .confirm(2, Continue, |_, _| true)
                    .await
            })
            .await?;
        assert!(matches!(result[0].1, Failed));
        assert!(matches!(result[1].1, Completed(_)));
        assert_eq!(
            *log.lock().unwrap(),
            [
                ("before", ids[0].clone()),
                ("before", ids[1].clone()),
                ("after", ids[1].clone()),
            ]
        );
        blocker.query("DROP TABLE extra").statement().await?;
        let retry = catalog
            .preview_fleet(&ids[..1], &steps, Migrate)
            .await?
            .confirm(1, Stop, |_, _| true)
            .await?;
        assert!(matches!(retry[0].1, Completed(_)));
        assert!(
            catalog
                .preview_fleet(ids, &steps, Fresh)
                .await?
                .confirm(2, Stop, |_, _| false)
                .await
                .is_err()
        );
        for operation in [Fresh, RollbackLast] {
            let results = catalog
                .preview_fleet(ids, &steps, operation)
                .await?
                .confirm(2, Stop, |_, _| true)
                .await?;
            assert!(
                results
                    .iter()
                    .all(|(_, status)| matches!(status, Completed(_)))
            );
        }
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn db_28_cancelled_commit_keeps_receipt_and_blocks_admission() -> laravel::Result<()> {
    use stero_tenancy::{
        database::maintenance::{Migration, Operation::Migrate},
        persistent_registry::{DatabaseEventError, DatabaseOutcome},
    };
    use tokio::sync::Notify;
    static COMMITTED: Notify = Notify::const_new();
    static RELEASE: Notify = Notify::const_new();
    let f = Fixture::new().await;
    let node = &f.first;
    let tenant = &f.ids[0];
    let catalog = node.catalog(&f.mappings).await;
    let steps = [Migration {
        name: "cancellation",
        up: |tx| {
            Box::pin(async move {
                tx.query("CREATE TABLE cancellation_marker(id INTEGER)")
                    .statement()
                    .await?;
                tx.after_commit(|| async {
                    COMMITTED.notify_one();
                    RELEASE.notified().await;
                    Ok(())
                })
                .await
            })
        },
        down: |tx| {
            Box::pin(async move {
                tx.query("DROP TABLE cancellation_marker")
                    .statement()
                    .await?;
                Ok(())
            })
        },
    }];
    run_central(node.issuer.grant_central()?, async {
        let preview = catalog.preview_fleet(std::slice::from_ref(tenant), &steps, Migrate).await?;
        let mut confirmation = Box::pin(preview.confirm(1, Stop, |_, _| true));
        tokio::select! {
            result = &mut confirmation => panic!("confirmation finished before settlement: {result:?}"),
            observed = tokio::time::timeout(Duration::from_secs(10), COMMITTED.notified()) => observed?,
        }
        drop(confirmation);
        let events = node.registry.database_events(tenant).await?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].outcome, DatabaseOutcome::Pending);
        let grant = node.grant(tenant).await;
        let entered = std::cell::Cell::new(false);
        let admission = run_durable_tenant(grant, async {
            entered.set(true);
            Ok(())
        }).await;
        RELEASE.notify_one();
        assert!(!entered.get());
        let error = admission.unwrap_err();
        assert_eq!(error.downcast_ref::<DatabaseEventError>(), Some(&DatabaseEventError::PendingReview));
        Ok(())
    }).await?
}
use laravel::{console::clap, testing::MakesConsoleRequests};
use stero_tenancy::durable::console::{CommandOutput, FleetConsole, Operator};

#[derive(clap::Parser)]
#[command(name = "probe")]
struct ProbeCommand {
    report: String,
    #[arg(long)]
    safe: bool,
}

#[laravel::console::command]
impl ProbeCommand {
    async fn handle(self, console: &mut laravel::console::Console) -> laravel::Result<u8> {
        assert_eq!(self.report, "report");
        assert!(self.safe);
        let id = current_tenant();
        let name = id.as_ref().map_or("central", TenantId::as_str);
        console.line(format!("{} for {name}", self.report));
        Ok(match name {
            "school-a" => {
                console.error("fixture failed");
                9
            }
            "central" => 3,
            _ => 0,
        })
    }
}

struct Probe {
    allow: bool,
    app: Arc<Application>,
}
impl Operator for Probe {
    fn permit(&self, command: &str, args: &[String], _: Option<&TenantId>) -> bool {
        self.allow
            && ((command == "list" && args == ["active"])
                || (command == "probe" && args == ["report", "--safe"]))
    }
    fn invoke(
        &self,
        command: String,
        args: Vec<String>,
    ) -> std::pin::Pin<Box<dyn Future<Output = laravel::Result<CommandOutput>> + Send>> {
        let app = self.app.clone();
        Box::pin(async move {
            let result = app.command_args(std::iter::once(command).chain(args)).await;
            Ok(CommandOutput {
                code: result.exit_code(),
                stdout: result.output().into(),
                stderr: result.error_output().into(),
            })
        })
    }
}
fn operator_app(node: &Node, allow: bool) -> Application {
    let downstream = Application::configure()
        .replace_env(Env::default())
        .with_commands(|commands, _| {
            commands.add::<ProbeCommand>();
        })
        .create();
    fleet_app(
        node,
        Arc::new(Probe {
            allow,
            app: Arc::new(downstream),
        }),
    )
}

fn fleet_app(node: &Node, operator: Arc<dyn Operator>) -> Application {
    let service = FleetConsole::new(node.authority(), operator);
    Application::configure()
        .replace_env(Env::default())
        .with_services(move |services| {
            services.instance(service);
        })
        .with_providers(|providers| {
            providers.add(stero_tenancy::provider::TenancyConsoleProvider::default());
        })
        .create()
}

struct ShellProbe {
    node: Authority,
    catalog: Arc<TenantDatabases>,
    other: TenantConnection,
    calls: Arc<AtomicUsize>,
}

impl Operator for ShellProbe {
    fn permit(&self, command: &str, args: &[String], tenant: Option<&TenantId>) -> bool {
        require_central().unwrap();
        if !tenant.is_some_and(|id| id.as_str() == "school-a") {
            return false;
        }
        if command == "rotate" {
            self.node.rotate_tenant(tenant.unwrap()).unwrap();
        }
        args.is_empty() && matches!(command, "shell" | "inspect" | "rotate")
    }

    fn invoke(
        &self,
        command: String,
        args: Vec<String>,
    ) -> std::pin::Pin<Box<dyn Future<Output = laravel::Result<CommandOutput>> + Send>> {
        assert_eq!(command, "inspect");
        assert!(args.is_empty());
        assert_eq!(current_tenant().unwrap().as_str(), "school-a");
        let central = self.node.grant_central().unwrap();
        let catalog = self.catalog.clone();
        let other = self.other.clone();
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            assert!(run_central(central, async {}).await.is_err());
            assert!(other.find::<Record>("records", 1).await.is_err());
            let row = catalog
                .current()?
                .find::<Record>("records", 1)
                .await?
                .unwrap();
            Ok(CommandOutput {
                code: 0,
                stdout: row.marker,
                stderr: String::new(),
            })
        })
    }
}

#[tokio::test]
async fn ops_12_shell_stays_in_selected_tenant_and_cleans_up() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let node = &fixture.first;
    let [a, b] = &fixture.ids;
    let catalog = node.catalog(&fixture.mappings).await;
    let other = run_durable_tenant(node.grant(b).await, async { catalog.current() }).await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let app = fleet_app(
        node,
        Arc::new(ShellProbe {
            node: node.issuer.clone(),
            catalog: catalog.clone(),
            other,
            calls: calls.clone(),
        }),
    );
    for selection in [
        "--central",
        "--all",
        "--tenant school-a --tenant school-b",
        "--tenant school-b",
    ] {
        app.command(&format!("tenancy:fleet shell {selection}"))
            .await
            .assert_failed();
    }
    let shell = "tenancy:fleet shell --tenant school-a";
    let prompt = "school-a>";
    let result = app
        .command(shell)
        .expects_question(prompt, "inspect")
        .expects_question(prompt, "inspect --tenant=school-b")
        .expects_question(prompt, "tenancy:fleet probe --central")
        .expects_question(prompt, "unapproved")
        .expects_question(prompt, "inspect")
        .expects_question(prompt, "exit")
        .await;
    result
        .assert_successful()
        .assert_error_output_contains("Shell command denied.");
    assert_eq!(
        result
            .output()
            .lines()
            .filter(|line| *line == "school-a: A")
            .count(),
        2
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
    assert!(require_central().is_err());
    assert!(catalog.current().is_err());
    assert!(node.drain(a).await.is_drained());
    assert!(node.drain(b).await.is_drained());

    app.command(shell)
        .expects_question(prompt, "rotate")
        .await
        .assert_failed()
        .assert_error_output_contains("Tenant shell closed.");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(node.drain(a).await.is_drained());
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
    Ok(())
}

#[tokio::test]
async fn ops_10_list_exact_targets() {
    let fixture = Fixture::new().await;
    let app = operator_app(&fixture.first, true);
    app.command("tenancy:fleet list --tenant school-b --status active")
        .await
        .assert_successful()
        .assert_output_contains("school-b active")
        .assert_output_missing("school-a");
    app.command("tenancy:fleet list --all --status bad")
        .await
        .assert_exit_code(2);
    operator_app(&fixture.first, false)
        .command("tenancy:fleet list --all")
        .await
        .assert_failed()
        .assert_output_missing("school-a");
}

#[tokio::test]
async fn ops_10_ops_14_typed_id_round_trips_through_console() -> laravel::Result<()> {
    let fixture = Fixture::new().await;
    let node = &fixture.first;
    let typed = TenantId::from_key(&7_i64)?;
    let legacy = "7".parse()?;
    run_central(node.issuer.grant_central()?, async {
        for id in [&typed, &legacy] {
            node.registry.create(id, &TenantMetadata::default()).await?;
            node.issuer.activate(id)?;
        }
        Ok::<_, laravel::Error>(())
    })
    .await??;
    let app = operator_app(node, true);
    let all = app.command("tenancy:fleet list --all").await;
    all.assert_successful();
    assert!(all.output().lines().any(|line| line == "7 active"));
    let label = all
        .output()
        .lines()
        .find(|line| line.starts_with("key:"))
        .unwrap()
        .strip_suffix(" active")
        .unwrap();
    let selected = app
        .command(&format!("tenancy:fleet list --tenant {label}"))
        .await;
    selected.assert_successful();
    assert_eq!(selected.output().trim(), format!("{label} active"));
    app.command(&format!(
        "tenancy:fleet probe --tenant {label} -- report --safe"
    ))
    .await
    .assert_successful()
    .assert_output_contains(&format!("{label}: report for 7"));
    app.command("tenancy:fleet list --tenant key:0g")
        .await
        .assert_failed();
    Ok(())
}

#[tokio::test]
async fn ops_11_scoped_command() {
    let fixture = Fixture::new().await;
    let app = operator_app(&fixture.first, true);
    app.command("tenancy:fleet probe --all -- report --safe")
        .await
        .assert_exit_code(1)
        .assert_output_contains("school-a: report for school-a")
        .assert_output_contains("school-b: report for school-b")
        .assert_error_output_contains("school-a: fixture failed")
        .assert_output_contains("school-a 9")
        .assert_output_contains("school-b 0");
    app.command("tenancy:fleet probe --all -- report --bad")
        .await
        .assert_failed()
        .assert_output_missing("school-a");
}

#[tokio::test]
async fn ops_14_explicit_selection() {
    let fixture = Fixture::new().await;
    let app = operator_app(&fixture.first, true);
    app.command("tenancy:fleet probe --central -- report --safe")
        .await
        .assert_exit_code(3)
        .assert_output_contains("central: report for central")
        .assert_output_contains("central 3");
    for selection in [
        "",
        "--central --all",
        "--all --tenant school-a",
        "--tenant unknown",
    ] {
        app.command(&format!("tenancy:fleet probe {selection} -- report --safe"))
            .await
            .assert_failed()
            .assert_output_missing("school-a");
    }
}
use std::sync::atomic::AtomicBool;
use stero_tenancy::durable::execution::{FailurePolicy::*, Outcome::*, Selection::*};

#[tokio::test]
async fn ctx_05_snapshot_policy_and_restoration() {
    let fixture = Fixture::new().await;
    let node = &fixture.first;
    let authority = node.authority();
    let [a, b] = fixture.ids.clone();
    let cancel = AtomicBool::new(false);
    run_central(node.issuer.grant_central().unwrap(), async {
        for ids in [
            vec![],
            vec![a.clone(), a.clone()],
            vec![a.clone(), "missing".parse().unwrap()],
        ] {
            assert!(
                authority
                    .execute_selected(Only(ids), Stop, &cancel, |_| true, |_| async { Ok(()) })
                    .await
                    .is_err()
            );
        }
        assert!(
            authority
                .execute_selected(
                    AllActive,
                    Continue,
                    &cancel,
                    |row| row.tenant_id() != &b,
                    |_| async {
                        panic!("denied snapshot");
                        #[allow(unreachable_code)]
                        Ok(())
                    }
                )
                .await
                .is_err()
        );
        for (policy, last) in [(Continue, Completed(7)), (Stop, Skipped)] {
            let result = authority
                .execute_selected(
                    Only(vec![b.clone(), a.clone()]),
                    policy,
                    &cancel,
                    |_| true,
                    |id| async move {
                        assert_eq!(current_tenant()?, id);
                        if id.as_str() == "school-a" {
                            return Err(ScopeError::Conflict.into());
                        }
                        Ok(7)
                    },
                )
                .await
                .unwrap();
            assert_eq!(result, vec![(a.clone(), Failed), (b.clone(), last)]);
            assert!(current_tenant().is_err());
        }
        let result = authority
            .execute_selected(
                AllActive,
                Continue,
                &cancel,
                |_| true,
                |_| async {
                    cancel.store(true, Ordering::Release);
                    Ok(())
                },
            )
            .await
            .unwrap();
        assert_eq!(result, vec![(a, Completed(())), (b, Cancelled)]);
    })
    .await
    .unwrap();
}
