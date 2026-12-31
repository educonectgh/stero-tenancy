mod support;
use laravel::{Application, config::Env, event::Event as NativeEvent};
use std::{
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use stero_tenancy::{
    Authority, ScopeError, TenantId, current_tenant,
    events::{
        BootstrappingTenancy, EndingTenancy, InitializingTenancy, RevertedToCentralContext,
        RevertingToCentralContext, TenancyBootstrapped, TenancyEnded, TenancyInitialized,
    },
    lifecycle::{Activation, Bootstrapper, Event, Pipeline, Start},
    require_central, run_central,
};
use support::{authority, grant};

type Log = Arc<Mutex<Vec<Event>>>;
#[derive(Clone, Copy)]
struct Extension(&'static str, &'static [&'static str]);
impl Bootstrapper for Extension {
    fn name(&self) -> &'static str {
        self.0
    }
    fn requires(&self) -> &'static [&'static str] {
        self.1
    }
    fn selected(&self, id: &TenantId) -> bool {
        self.0 != "extra" || id.as_str() == "a"
    }
    fn prepare(&self, _: &TenantId) -> laravel::Result<Box<dyn Activation>> {
        Ok(Box::new(*self))
    }
}
impl Activation for Extension {
    fn start(&mut self) -> Start<'_> {
        Box::pin(async move {
            current_tenant()?;
            match self.0 {
                "fail" => Err(ScopeError::Conflict.into()),
                "stall" => std::future::pending().await,
                _ => Ok(()),
            }
        })
    }
    fn revert(self: Box<Self>) -> laravel::Result<()> {
        if self.0 == "broken" {
            return Err(ScopeError::Unavailable.into());
        }
        Ok(())
    }
}
fn pipeline(issuer: &Authority, steps: &[Extension], log: &Log) -> laravel::Result<Pipeline> {
    let log = log.clone();
    Ok(Pipeline::new(
        issuer.verifier(),
        steps
            .iter()
            .map(|x| Box::new(*x) as Box<dyn Bootstrapper>)
            .collect(),
    )?
    .listen(move |_, event| {
        log.lock().unwrap().push(event);
        Ok(())
    }))
}
#[tokio::test]
async fn per_tenant_selection_dependency_validation_and_order() {
    use Event::*;
    let issuer = authority(&["a", "b"]);
    let log = Log::default();
    let base = Extension("base", &[]);
    let extra = Extension("extra", &["base"]);
    assert!(pipeline(&issuer, &[extra, base], &log).is_err());
    assert!(pipeline(&issuer, &[base, base], &log).is_err());
    let p = pipeline(&issuer, &[base, extra], &log).unwrap();
    for name in ["a", "b"] {
        let id = name.parse().unwrap();
        assert_eq!(
            p.run(grant(&issuer, &id), async { Ok(current_tenant()?) })
                .await
                .unwrap(),
            id
        );
        let mut expected = vec![Initializing, Starting("base"), Started("base")];
        if name == "a" {
            expected.extend([Starting("extra"), Started("extra")]);
        }
        expected.extend([Ready, Ending]);
        if name == "a" {
            expected.extend([Reverting("extra"), Reverted("extra")]);
        }
        expected.extend([Reverting("base"), Reverted("base"), Ended]);
        assert_eq!(std::mem::take(&mut *log.lock().unwrap()), expected);
    }
    let invalid = pipeline(
        &issuer,
        &[base, extra, Extension("depends", &["extra"])],
        &log,
    )
    .unwrap();
    assert!(
        invalid
            .run(grant(&issuer, &"b".parse().unwrap()), async { Ok(()) })
            .await
            .is_err()
    );
    assert!(!log.lock().unwrap().contains(&Starting("base")));
}
#[tokio::test]
async fn partial_start_cleanup_failure_observer_error_and_cancel_are_contained() {
    use Event::*;
    let issuer = authority(&["a"]);
    let log = Log::default();
    let id = "a".parse().unwrap();
    let base = Extension("base", &[]);
    for kind in ["fail", "stall", "broken", "listener"] {
        let mut p = pipeline(&issuer, &[base, Extension(kind, &[])], &log).unwrap();
        if kind == "listener" {
            let output = log.clone();
            p = p.listen(move |_, event| {
                output.lock().unwrap().push(event);
                if event == Ready || event == Ending {
                    return Err(ScopeError::Conflict.into());
                }
                Ok(())
            });
        }
        let result = tokio::time::timeout(
            Duration::from_millis(20),
            p.run(grant(&issuer, &id), async {
                assert_eq!(kind, "broken");
                Ok(())
            }),
        )
        .await;
        if kind == "stall" {
            assert!(result.is_err());
        } else {
            assert!(result.unwrap().is_err());
        }
        let events = std::mem::take(&mut *log.lock().unwrap());
        assert!(events.ends_with(&[Reverting("base"), Reverted("base"), Ended]));
        assert_eq!(
            events
                .iter()
                .filter(|event| **event == Reverting(kind))
                .count(),
            1
        );
        assert_eq!(events.contains(&Cancelled), kind == "stall");
        assert_eq!(events.contains(&Quarantined(kind)), kind == "broken");
        if kind == "broken" {
            assert_eq!(p.quarantined().collect::<Vec<_>>(), ["broken"]);
            assert!(p.run(grant(&issuer, &id), async { Ok(()) }).await.is_err());
            log.lock().unwrap().clear();
        }
        assert_eq!(current_tenant(), Err(ScopeError::Missing));
    }
}

#[tokio::test]
async fn handler_unwind_reverts_all_steps_in_reverse_order() {
    use Event::*;
    let log = Log::default();
    let issuer = authority(&["a"]);
    let p = pipeline(
        &issuer,
        &[Extension("base", &[]), Extension("extra", &["base"])],
        &log,
    )
    .unwrap();
    let owner = grant(&issuer, &"a".parse().unwrap());
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events(|events, _| {
            events.listen(
                async |_: NativeEvent<TenancyEnded>| -> laravel::Result<()> {
                    panic!("async ending notification ran during unwind")
                },
            );
        })
        .create();
    let task = tokio::spawn(async move {
        app.scope(async || {
            p.run::<()>(owner, async {
                tokio::task::yield_now().await;
                panic!("synthetic handler failure")
            })
            .await
        })
        .await
    });
    let panic = task.await.unwrap_err().into_panic();
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"synthetic handler failure")
    );
    assert!(log.lock().unwrap().ends_with(&[
        Failed,
        Ending,
        Reverting("extra"),
        Reverted("extra"),
        Reverting("base"),
        Reverted("base"),
        Ended
    ]));
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
}

#[tokio::test]
async fn cancelling_a_native_ending_listener_reverts_the_session_and_restores_central()
-> laravel::Result<()> {
    use Event::*;
    let log = Log::default();
    let issuer = authority(&["a"]);
    let id = "a".parse()?;
    let p = pipeline(&issuer, &[Extension("base", &[])], &log)?;
    let entered = Arc::new(tokio::sync::Notify::new());
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events({
            let entered = entered.clone();
            move |events, _| {
                events.listen(move |_: NativeEvent<EndingTenancy>| {
                    let entered = entered.clone();
                    async move {
                        current_tenant()?;
                        entered.notify_one();
                        std::future::pending::<laravel::Result<()>>().await
                    }
                });
                events.listen(
                    async |_: NativeEvent<TenancyEnded>| -> laravel::Result<()> {
                        panic!("cancelled execution delivered its async after-event")
                    },
                );
            }
        })
        .create();
    app.scope(async || {
        run_central(issuer.grant_central()?, async {
            let listener_entered = tokio::select! {
                _ = entered.notified() => true,
                _ = p.run(grant(&issuer, &id), async { Ok(()) }) => false,
            };
            assert!(listener_entered);
            require_central()?;
            assert!(log.lock().unwrap().ends_with(&[
                Cancelled,
                Ending,
                Reverting("base"),
                Reverted("base"),
                Ended,
            ]));
            Ok::<_, ScopeError>(())
        })
        .await??;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn native_events_bracket_activation_and_use_session_cleanup() -> laravel::Result<()> {
    use Event::*;

    #[derive(Debug, PartialEq, Eq)]
    enum Delivery {
        Native(&'static str),
        Observer(Event),
        Handler,
    }
    use Delivery::*;

    let issuer = authority(&["a"]);
    let foreign = authority(&["a"]);
    let tenant = "a".parse::<TenantId>()?;

    for scenario in ["success", "fail", "reject", "rotate", "teardown_errors"] {
        let log = Arc::new(Mutex::new(Vec::new()));
        let app = Application::configure()
            .replace_env(Env::default())
            .with_events({
                let log = log.clone();
                let issuer = issuer.clone();
                move |events, _| {
                    macro_rules! record {
                        ($event:ty, $name:literal) => {{
                            let log = log.clone();
                            let issuer = issuer.clone();
                            events.listen(move |event: NativeEvent<$event>| {
                                let log = log.clone();
                                let issuer = issuer.clone();
                                async move {
                                    if matches!($name, "reverted" | "ended") {
                                        require_central()?;
                                        assert_eq!(current_tenant(), Err(ScopeError::Conflict));
                                    } else {
                                        assert_eq!(event.tenant, current_tenant()?);
                                    }
                                    log.lock()
                                        .unwrap()
                                        .push((Native($name), event.tenant.clone()));
                                    if $name == "bootstrapped" {
                                        tokio::task::yield_now().await;
                                        match scenario {
                                            "reject" => {
                                                return Err(
                                                    io::Error::other("listener rejected").into()
                                                );
                                            }
                                            "rotate" => issuer.rotate_tenant(&event.tenant)?,
                                            _ => {}
                                        }
                                    }
                                    if scenario == "teardown_errors"
                                        && matches!(
                                            $name,
                                            "ending" | "reverting" | "reverted" | "ended"
                                        )
                                    {
                                        return Err(
                                            io::Error::other("teardown listener failed").into()
                                        );
                                    }
                                    Ok(())
                                }
                            });
                        }};
                    }
                    record!(InitializingTenancy, "initializing");
                    record!(TenancyInitialized, "initialized");
                    record!(BootstrappingTenancy, "bootstrapping");
                    record!(TenancyBootstrapped, "bootstrapped");
                    record!(EndingTenancy, "ending");
                    record!(RevertingToCentralContext, "reverting");
                    record!(RevertedToCentralContext, "reverted");
                    record!(TenancyEnded, "ended");
                }
            })
            .create();
        let second = if scenario == "fail" { "fail" } else { "extra" };
        let pipeline = Pipeline::new(
            issuer.verifier(),
            vec![
                Box::new(Extension("base", &[])),
                Box::new(Extension(second, &["base"])),
            ],
        )?
        .listen({
            let log = log.clone();
            move |tenant, event| {
                log.lock().unwrap().push((Observer(event), tenant.clone()));
                Ok(())
            }
        });

        app.scope(async || {
            let error = pipeline
                .run::<()>(grant(&foreign, &tenant), async {
                    panic!("foreign handler ran")
                })
                .await
                .unwrap_err();
            assert_eq!(error.downcast_ref(), Some(&ScopeError::Conflict));
            assert!(log.lock().unwrap().is_empty());

            let result = run_central(issuer.grant_central()?, async {
                let result = pipeline
                    .run(grant(&issuer, &tenant), async {
                        assert!(matches!(scenario, "success" | "teardown_errors"));
                        log.lock().unwrap().push((Handler, current_tenant()?));
                        Ok(())
                    })
                    .await;
                require_central()?;
                result
            })
            .await?;
            let mut expected = vec![
                Native("initializing"),
                Native("initialized"),
                Observer(Initializing),
                Native("bootstrapping"),
                Observer(Starting("base")),
                Observer(Started("base")),
                Observer(Starting(second)),
            ];
            if scenario != "fail" {
                expected.extend([
                    Observer(Started(second)),
                    Observer(Ready),
                    Native("bootstrapped"),
                ]);
            }
            match scenario {
                "success" | "teardown_errors" => {
                    result?;
                    expected.push(Handler);
                }
                "reject" => assert_eq!(result.unwrap_err().to_string(), "listener rejected"),
                "rotate" => {
                    assert_eq!(result.unwrap_err().downcast_ref(), Some(&ScopeError::Stale))
                }
                "fail" => assert_eq!(
                    result.unwrap_err().downcast_ref(),
                    Some(&ScopeError::Conflict)
                ),
                _ => unreachable!(),
            }
            if scenario != "rotate" {
                expected.extend([Native("ending"), Native("reverting")]);
            }
            if !matches!(scenario, "success" | "teardown_errors") {
                expected.push(Observer(Failed));
            }
            expected.extend([
                Observer(Ending),
                Observer(Reverting(second)),
                Observer(Reverted(second)),
                Observer(Reverting("base")),
                Observer(Reverted("base")),
                Observer(Ended),
            ]);
            if scenario != "rotate" {
                expected.push(Native("reverted"));
            }
            expected.push(Native("ended"));
            assert_eq!(
                *log.lock().unwrap(),
                expected
                    .into_iter()
                    .map(|event| (event, tenant.clone()))
                    .collect::<Vec<_>>()
            );
            assert_eq!(current_tenant(), Err(ScopeError::Missing));
            Ok::<_, laravel::Error>(())
        })
        .await?;
    }
    Ok(())
}
