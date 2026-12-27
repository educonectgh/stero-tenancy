mod support;
use rust_tenancy_lab::{
    Authority, ScopeError, TenantId, current_tenant,
    lifecycle::{Activation, Bootstrapper, Event, Pipeline, Start},
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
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
    let task = tokio::spawn(async move {
        let _ = p
            .run::<()>(owner, async {
                tokio::task::yield_now().await;
                panic!("synthetic handler failure")
            })
            .await;
    });
    assert!(task.await.unwrap_err().is_panic());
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
