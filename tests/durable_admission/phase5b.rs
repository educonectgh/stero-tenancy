use super::*;
use laravel::testing::MakesConsoleRequests;
use rust_tenancy_lab::durable::console::{FleetCommand, FleetConsole, Operator};

struct Probe(bool);
impl Operator for Probe {
    fn permit(&self, command: &str, args: &[String], _: Option<&TenantId>) -> bool {
        self.0
            && ((command == "list" && args == ["active"])
                || (command == "probe" && args == ["report", "--safe"]))
    }
    fn invoke(
        &self,
        _: String,
        _: Vec<String>,
    ) -> std::pin::Pin<Box<dyn Future<Output = laravel::Result<u8>> + Send>> {
        Box::pin(async {
            Ok(match current_tenant() {
                Ok(id) if id.as_str() == "school-a" => 9,
                Ok(_) => 0,
                Err(_) => 3,
            })
        })
    }
}
fn operator_app(node: &Node, allow: bool) -> Application {
    let service = FleetConsole::new(node.authority(), Arc::new(Probe(allow)));
    Application::configure()
        .replace_env(Env::default())
        .with_services(move |services| {
            services.instance(service);
        })
        .with_commands(|commands, _| {
            commands.add::<FleetCommand>();
        })
        .create()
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
async fn ops_11_scoped_command() {
    let fixture = Fixture::new().await;
    let app = operator_app(&fixture.first, true);
    app.command("tenancy:fleet probe --all -- report --safe")
        .await
        .assert_exit_code(1)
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
use rust_tenancy_lab::durable::execution::{FailurePolicy::*, Outcome::*, Selection::*};
use std::sync::atomic::AtomicBool;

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
