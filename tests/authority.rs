mod support;

use std::{
    cell::Cell,
    future::{pending, ready},
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use rust_tenancy_lab::{ScopeError, TenantId, current_tenant, run_central, run_tenant};
use support::{authority, grant};

fn tenant(value: &str) -> TenantId {
    value.parse().unwrap()
}

#[tokio::test]
async fn copied_identity_and_foreign_issuer_do_not_grant_access() {
    let issuer = authority(&["a"]);
    let other = authority(&["a"]);
    let a = tenant("a");
    let owner = issuer.verifier().snapshot_tenant(&a).unwrap();

    assert_eq!(owner.require_current(), Err(ScopeError::Missing));
    assert_eq!(
        other.grant_tenant(owner.clone()).err(),
        Some(ScopeError::Conflict)
    );
    run_tenant(grant(&other, &a), async {
        assert_eq!(current_tenant(), Ok(a.clone()));
        assert_eq!(owner.require_current(), Err(ScopeError::Conflict));
    })
    .await
    .unwrap();
    run_central(other.grant_central().unwrap(), async {
        assert_eq!(
            issuer.verifier().require_central(),
            Err(ScopeError::Conflict)
        );
        assert_eq!(
            run_tenant(grant(&issuer, &a), async { unreachable!() }).await,
            Err(ScopeError::Conflict)
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn retired_and_recreated_identity_cannot_revive_old_grant_or_snapshot() {
    let issuer = authority(&["a", "b"]);
    let a = tenant("a");
    let b = tenant("b");
    let verifier = issuer.verifier();
    let stale = verifier.snapshot_tenant(&a).unwrap();
    let b_owner = verifier.snapshot_tenant(&b).unwrap();
    let unconsumed = issuer.grant_tenant(stale.clone()).unwrap();

    assert_eq!(issuer.activate(&a), Err(ScopeError::Conflict));
    issuer.retire(&a).unwrap();
    assert_eq!(verifier.snapshot_tenant(&a).err(), Some(ScopeError::Stale));
    issuer.activate(&a).unwrap();

    assert_eq!(
        issuer.grant_tenant(stale.clone()).err(),
        Some(ScopeError::Stale)
    );
    let side_effects = Cell::new(0);
    assert_eq!(
        run_tenant(unconsumed, async { side_effects.set(1) }).await,
        Err(ScopeError::Stale)
    );
    assert_eq!(side_effects.get(), 0);
    run_tenant(grant(&issuer, &a), async {
        assert_eq!(stale.require_current(), Err(ScopeError::Stale));
        verifier
            .snapshot_tenant(&a)
            .unwrap()
            .require_current()
            .unwrap();
    })
    .await
    .unwrap();
    run_tenant(grant(&issuer, &b), async {
        b_owner.require_current().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rotation_during_a_suspended_scope_denies_further_work() {
    let issuer = authority(&["a"]);
    let a = tenant("a");
    let owner = issuer.verifier().snapshot_tenant(&a).unwrap();
    let entered = Cell::new(false);
    let resumed = Cell::new(false);
    let mut execution = pin!(run_tenant(grant(&issuer, &a), async {
        owner.require_current().unwrap();
        entered.set(true);
        tokio::task::yield_now().await;
        resumed.set(true);
    }));
    tokio::select! {
        biased;
        _ = execution.as_mut() => panic!("execution should suspend"),
        _ = ready(()) => {}
    }
    assert!(entered.get());
    issuer.rotate_tenant(&a).unwrap();
    assert_eq!(execution.await, Err(ScopeError::Stale));
    assert!(!resumed.get());
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
}

struct DropCheck<'a> {
    result: &'a Cell<Option<Result<(), ScopeError>>>,
    owner: &'a rust_tenancy_lab::TenantSnapshot,
}

impl Drop for DropCheck<'_> {
    fn drop(&mut self) {
        self.result.set(Some(self.owner.require_current()));
    }
}

#[tokio::test]
async fn fresh_same_tenant_scope_cannot_resume_a_child_of_a_closed_scope() {
    let issuer = authority(&["a"]);
    let a = tenant("a");
    let dropped = Cell::new(None);
    let owner = issuer.verifier().snapshot_tenant(&a).unwrap();
    let mut child = pin!(run_tenant(grant(&issuer, &a), async {
        let _check = DropCheck {
            result: &dropped,
            owner: &owner,
        };
        pending::<()>().await;
        unreachable!("a closed parent may not be revived");
    }));

    run_tenant(grant(&issuer, &a), async {
        tokio::select! {
            biased;
            _ = child.as_mut() => unreachable!(),
            _ = ready(()) => {}
        }
    })
    .await
    .unwrap();

    assert_eq!(
        run_tenant(grant(&issuer, &a), child).await,
        Ok(Err(ScopeError::Conflict))
    );
    assert_eq!(dropped.take(), Some(Err(ScopeError::Missing)));
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
}

#[tokio::test]
async fn wrong_parent_resume_and_cancellation_drop_without_tenancy_authority() {
    let issuer = authority(&["a", "b"]);
    let a = tenant("a");
    let b = tenant("b");
    let owner = issuer.verifier().snapshot_tenant(&a).unwrap();

    for resume in [true, false] {
        let dropped = Cell::new(None);
        let mut execution = Box::pin(run_tenant(grant(&issuer, &a), async {
            owner.require_current().unwrap();
            let _check = DropCheck {
                result: &dropped,
                owner: &owner,
            };
            pending::<()>().await;
        }));
        tokio::select! {
            biased;
            _ = execution.as_mut() => panic!("execution should suspend"),
            _ = ready(()) => {}
        }

        run_tenant(grant(&issuer, &b), async {
            if resume {
                assert_eq!(execution.await, Err(ScopeError::Conflict));
            } else {
                drop(execution);
            }
            assert_eq!(dropped.get(), Some(Err(ScopeError::Missing)));
            assert_eq!(current_tenant(), Ok(b.clone()));
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn suspended_root_cannot_resume_in_a_different_tokio_task() {
    let issuer = authority(&["a"]);
    let a = tenant("a");
    let mut execution = Box::pin(run_tenant(grant(&issuer, &a), async {
        tokio::task::yield_now().await;
        current_tenant()
    }));
    tokio::select! {
        biased;
        _ = execution.as_mut() => panic!("execution should suspend"),
        _ = ready(()) => {}
    }

    assert_eq!(
        tokio::spawn(async move {
            assert_eq!(current_tenant(), Err(ScopeError::Missing));
            execution.await
        })
        .await
        .unwrap(),
        Err(ScopeError::Conflict)
    );
}

#[tokio::test]
async fn central_rotation_denies_previously_issued_central_grants() {
    let issuer = authority(&["a"]);
    let verifier = issuer.verifier();
    let old = issuer.grant_central().unwrap();
    issuer.rotate_central().unwrap();
    assert_eq!(
        run_central(old, async { unreachable!() }).await,
        Err(ScopeError::Stale)
    );
    run_central(issuer.grant_central().unwrap(), async {
        verifier.require_central().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_thousand_concurrent_authorized_operations_are_isolated() {
    const OPERATIONS: usize = 1000;
    let issuer = authority(&["a", "b"]);
    let ids = [tenant("a"), tenant("b")];
    let owners = ids
        .each_ref()
        .map(|id| issuer.verifier().snapshot_tenant(id).unwrap());
    let effects = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let barrier = Arc::new(tokio::sync::Barrier::new(OPERATIONS + 1));
    let mut joins = Vec::with_capacity(OPERATIONS);
    for i in 0..OPERATIONS {
        let index = i % 2;
        let grant = grant(&issuer, &ids[index]);
        let id = ids[index].clone();
        let own = owners[index].clone();
        let foreign = owners[1 - index].clone();
        let effects = effects.clone();
        let barrier = barrier.clone();
        joins.push(tokio::spawn(async move {
            assert_eq!(current_tenant(), Err(ScopeError::Missing));
            run_tenant(grant, async {
                assert_eq!(current_tenant(), Ok(id.clone()));
                own.require_current().unwrap();
                assert_eq!(foreign.require_current(), Err(ScopeError::Conflict));
                barrier.wait().await;
                tokio::task::yield_now().await;
                assert_eq!(current_tenant(), Ok(id));
                own.require_current().unwrap();
                assert_eq!(foreign.require_current(), Err(ScopeError::Conflict));
                effects[index].fetch_add(1, Ordering::Relaxed);
            })
            .await
            .unwrap();
            assert_eq!(current_tenant(), Err(ScopeError::Missing));
        }));
    }
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        barrier.wait().await;
        for join in joins {
            join.await.unwrap();
        }
    })
    .await
    .expect("all operations must finish without deadlock");
    assert_eq!(effects[0].load(Ordering::Relaxed), OPERATIONS / 2);
    assert_eq!(effects[1].load(Ordering::Relaxed), OPERATIONS / 2);
}
