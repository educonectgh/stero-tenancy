use std::{
    cell::Cell,
    future::{pending, ready},
    pin::pin,
    sync::atomic::{AtomicUsize, Ordering},
};

use rust_tenancy_lab::{
    InvalidTenantId, LookupError, ScopeError, TenantId, TenantRegistry, current_tenant,
    lookup_tenant, require_central, require_tenant, run_central, run_tenant,
};

fn tenant(value: &str) -> TenantId {
    value.parse().unwrap()
}

#[test]
fn tenant_id_preserves_valid_identifiers_and_rejects_invalid_ones() {
    let id = tenant("School-A.01");
    assert_eq!(id.as_str(), "School-A.01");
    assert_eq!(id, tenant("School-A.01"));
    assert_ne!(id, tenant("school-a.01"));

    for invalid in ["", " ", " a", "a ", "a\0b", "a\nb", "a\u{a0}"] {
        assert_eq!(invalid.parse::<TenantId>(), Err(InvalidTenantId));
    }
}

#[tokio::test]
async fn missing_or_conflicting_scope_fails_closed() {
    let a = tenant("a");
    let b = tenant("b");
    assert_eq!(require_central(), Err(ScopeError::Missing));
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
    assert_eq!(require_tenant(&a), Err(ScopeError::Missing));

    run_central(async {
        assert_eq!(require_tenant(&a), Err(ScopeError::Conflict));
        assert_eq!(current_tenant(), Err(ScopeError::Conflict));
    })
    .await
    .unwrap();

    run_tenant(a.clone(), async {
        assert_eq!(require_central(), Err(ScopeError::Conflict));
        assert_eq!(require_tenant(&b), Err(ScopeError::Conflict));
        assert_eq!(
            run_central(async { unreachable!() }).await,
            Err(ScopeError::Conflict)
        );
        assert_eq!(
            run_tenant(b, async { unreachable!() }).await,
            Err(ScopeError::Conflict)
        );
        require_tenant(&a).unwrap();
    })
    .await
    .unwrap();
}

struct Registry {
    calls: AtomicUsize,
    result: Result<Option<TenantId>, &'static str>,
}

impl Registry {
    fn new(result: Result<Option<TenantId>, &'static str>) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            result,
        }
    }
}

impl TenantRegistry for Registry {
    type Error = &'static str;

    async fn find(&self, _id: &TenantId) -> Result<Option<TenantId>, Self::Error> {
        struct CheckCentralOnDrop;

        impl Drop for CheckCentralOnDrop {
            fn drop(&mut self) {
                require_central().unwrap();
            }
        }

        require_central().unwrap();
        let _check_drop = CheckCentralOnDrop;
        self.calls.fetch_add(1, Ordering::Relaxed);
        tokio::task::yield_now().await;
        require_central().unwrap();
        self.result.clone()
    }
}

#[tokio::test]
async fn lookup_requires_central_scope_and_preserves_lookup_outcomes() {
    let a = tenant("a");
    let registry = Registry::new(Ok(Some(a.clone())));
    assert_eq!(
        lookup_tenant(&registry, &a).await,
        Err(LookupError::Scope(ScopeError::Missing))
    );
    assert_eq!(
        run_tenant(a.clone(), lookup_tenant(&registry, &a))
            .await
            .unwrap(),
        Err(LookupError::Scope(ScopeError::Conflict))
    );
    assert_eq!(registry.calls.load(Ordering::Relaxed), 0);

    run_central(async {
        assert_eq!(lookup_tenant(&registry, &a).await, Ok(Some(a.clone())));
        assert_eq!(lookup_tenant(&Registry::new(Ok(None)), &a).await, Ok(None));
        assert_eq!(
            lookup_tenant(&Registry::new(Err("unavailable")), &a).await,
            Err(LookupError::Backend("unavailable"))
        );
        assert_eq!(
            lookup_tenant(&Registry::new(Ok(Some(tenant("b")))), &a).await,
            Err(LookupError::MismatchedTenant)
        );
    })
    .await
    .unwrap();
    assert_eq!(registry.calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn concurrent_siblings_keep_their_own_identity() {
    let a = tenant("a");
    let b = tenant("b");
    run_central(async {
        let a_started = Cell::new(false);
        let b_started = Cell::new(false);
        let (first, second, _) = tokio::join!(
            run_tenant(a.clone(), async {
                require_tenant(&a).unwrap();
                a_started.set(true);
                tokio::task::yield_now().await;
                assert!(b_started.get());
                assert_eq!(current_tenant(), Ok(a.clone()));
                assert_eq!(require_tenant(&b), Err(ScopeError::Conflict));
            }),
            run_tenant(b.clone(), async {
                require_tenant(&b).unwrap();
                b_started.set(true);
                tokio::task::yield_now().await;
                assert!(a_started.get());
                assert_eq!(current_tenant(), Ok(b.clone()));
                assert_eq!(require_tenant(&a), Err(ScopeError::Conflict));
            }),
            async { require_central().unwrap() },
        );
        first.unwrap();
        second.unwrap();
        require_central().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nesting_restores_the_enclosing_scope_after_success_and_error() {
    let a = tenant("a");
    run_central(async {
        run_central(async { require_central().unwrap() })
            .await
            .unwrap();
        require_central().unwrap();
        let result = run_tenant(a.clone(), async {
            assert_eq!(
                run_tenant(a.clone(), async { current_tenant().unwrap() }).await,
                Ok(a.clone())
            );
            require_tenant(&a).unwrap();
            Err::<(), _>("operation failed")
        })
        .await;
        assert_eq!(result, Ok(Err("operation failed")));
        require_central().unwrap();
    })
    .await
    .unwrap();
    assert_eq!(require_central(), Err(ScopeError::Missing));
}

#[tokio::test]
async fn cancellation_drops_the_operation_in_scope_and_restores_the_parent() {
    struct RecordDrop<'a>(&'a Cell<Option<Result<TenantId, ScopeError>>>);

    impl Drop for RecordDrop<'_> {
        fn drop(&mut self) {
            self.0.set(Some(current_tenant()));
        }
    }

    let a = tenant("a");
    let dropped_in = Cell::new(None);
    run_central(async {
        tokio::select! {
            biased;
            _ = run_tenant(a.clone(), async {
                let _record = RecordDrop(&dropped_in);
                pending::<()>().await;
            }) => unreachable!(),
            _ = ready(()) => {},
        }
        assert_eq!(dropped_in.take(), Some(Ok(a)));
        require_central().unwrap();
    })
    .await
    .unwrap();
    assert_eq!(require_central(), Err(ScopeError::Missing));
}

#[tokio::test]
async fn a_pending_tenant_operation_cannot_resume_under_a_conflicting_tenant() {
    let mut operation = pin!(run_tenant(tenant("a"), async {
        tokio::task::yield_now().await;
        unreachable!("the operation must not resume under a different tenant");
    }));
    tokio::select! {
        biased;
        _ = operation.as_mut() => unreachable!(),
        _ = ready(()) => {},
    }
    assert_eq!(
        run_tenant(tenant("b"), operation).await,
        Ok(Err(ScopeError::Conflict))
    );
}

#[tokio::test]
async fn a_pending_registry_lookup_cannot_resume_outside_central_scope() {
    let a = tenant("a");
    let registry = Registry::new(Ok(Some(a.clone())));
    let mut lookup = pin!(lookup_tenant(&registry, &a));
    run_central(async {
        tokio::select! {
            biased;
            _ = lookup.as_mut() => unreachable!(),
            _ = ready(()) => {},
        }
    })
    .await
    .unwrap();
    assert_eq!(registry.calls.load(Ordering::Relaxed), 1);
    assert_eq!(lookup.await, Err(LookupError::Scope(ScopeError::Missing)));
}

#[tokio::test]
async fn spawned_tasks_start_unscoped_and_can_enter_an_explicit_scope() {
    let a = tenant("a");
    run_central(async {
        assert_eq!(
            tokio::spawn(async { require_central() }).await.unwrap(),
            Err(ScopeError::Missing)
        );
        run_tenant(a.clone(), async {
            let child_id = a.clone();
            let child = tokio::spawn(async move {
                assert_eq!(current_tenant(), Err(ScopeError::Missing));
                assert_eq!(require_central(), Err(ScopeError::Missing));
                run_tenant(child_id, async { current_tenant().unwrap() })
                    .await
                    .unwrap()
            });
            assert_eq!(child.await.unwrap(), a);
            require_tenant(&a).unwrap();
        })
        .await
        .unwrap();
        require_central().unwrap();
    })
    .await
    .unwrap();
}
