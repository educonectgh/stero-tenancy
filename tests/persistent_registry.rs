use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use laravel::config::database::{ConnectionConfig, Database, SqliteOptions};
use laravel::db::{Connection, DatabaseManager};
use laravel::str::{Ulid, Uuid};
use rust_tenancy_lab::persistent_registry::{
    BuiltinIdGenerator, RegistryError, SqliteRegistry, TenantIdGenerator, TenantMetadata,
};
use rust_tenancy_lab::{
    Authority, BoundRegistry, ScopeError, TenantId, TenantKeyKind, TenantNamespace, lookup_tenant,
    run_central, run_tenant,
};
use serde_json::json;

#[path = "support/registry_contract.rs"]
mod registry_contract;

fn record_error<T: std::fmt::Debug>(result: laravel::Result<T>, expected: RegistryError) {
    assert_eq!(
        result.unwrap_err().downcast_ref::<RegistryError>(),
        Some(&expected)
    );
}

fn scope_error<T: std::fmt::Debug>(result: laravel::Result<T>, expected: ScopeError) {
    assert_eq!(
        result.unwrap_err().downcast_ref::<ScopeError>(),
        Some(&expected)
    );
}

async fn create(issuer: &Authority, path: &Path) -> SqliteRegistry {
    run_central(
        issuer.grant_central().unwrap(),
        SqliteRegistry::create_sqlite(&issuer.verifier(), path),
    )
    .await
    .unwrap()
    .unwrap()
}

async fn reopen(issuer: &Authority, path: &Path) -> SqliteRegistry {
    run_central(
        issuer.grant_central().unwrap(),
        SqliteRegistry::open_sqlite(&issuer.verifier(), path),
    )
    .await
    .unwrap()
    .unwrap()
}

#[tokio::test]
async fn shared_central_registry_contract_preserves_legacy_sqlite() -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("contract.sqlite");
    let issuer = Authority::new();
    let first = create(&issuer, &path).await;
    let second = reopen(&issuer, &path).await;
    registry_contract::exercise(&issuer, &first, &second).await?;
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = events.clone();
    let first = first.with_observer(move |stage, event| {
        sink.lock().unwrap().push((stage, event.clone()));
    });
    registry_contract::exercise_lifecycle(&issuer, &first, &second, &events).await?;
    // The contract is not a new store or an alternate admission path.
    let reopened = reopen(&issuer, &path).await;
    run_central(issuer.grant_central()?, async {
        let id = TenantId::from_key("777")?;
        let row = reopened.get(&id).await?.unwrap();
        assert!(!row.is_active());
        assert_eq!(reopened.drain_status(&id).await?.executions, 0);
        assert_eq!(reopened.drain_status(&id).await?.operations, 0);
        Ok::<_, laravel::Error>(())
    })
    .await??;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct SchoolProfile {
    grades: Vec<u8>,
    enabled: bool,
}

impl SchoolProfile {
    fn metadata(&self, name: &str) -> TenantMetadata {
        TenantMetadata::new(json!({
            "name": name,
            "profile": {"grades": self.grades, "enabled": self.enabled},
        }))
        .unwrap()
    }

    fn from_metadata(metadata: &TenantMetadata) -> Self {
        let profile = &metadata.properties()["profile"];
        Self {
            grades: serde_json::from_value(profile["grades"].clone()).unwrap(),
            enabled: serde_json::from_value(profile["enabled"].clone()).unwrap(),
        }
    }
}

#[tokio::test]
async fn typed_records_metadata_and_retirement_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("central.sqlite");
    let first = Authority::new();
    let registry = create(&first, &path).await;
    let namespace: TenantNamespace = "district".parse().unwrap();
    let ids = [
        TenantId::from_key("42").unwrap(),
        TenantId::from_key(&42_i64).unwrap(),
        TenantId::from_key(&42_u64).unwrap(),
        TenantId::from_key("42")
            .unwrap()
            .with_namespace(&namespace)
            .unwrap(),
        TenantId::from_key(
            &"123e4567-e89b-12d3-a456-426614174000"
                .parse::<Uuid>()
                .unwrap(),
        )
        .unwrap(),
        TenantId::from_key(&"01arz3ndektsv4rrffq69g5fav".parse::<Ulid>().unwrap()).unwrap(),
        TenantId::custom("school.key", "42").unwrap(),
        TenantId::from_key("School-A").unwrap(),
        TenantId::from_key("school-a").unwrap(),
    ];
    let original_profile = SchoolProfile {
        grades: vec![1, 2],
        enabled: true,
    };
    let updated_profile = SchoolProfile {
        grades: vec![3, 4],
        enabled: false,
    };
    let original = original_profile.metadata("Synthetic school 'A'");
    let updated = updated_profile.metadata("fixture update");
    let old = run_central(first.grant_central().unwrap(), async {
        for id in &ids {
            let created = registry.create(id, &original).await.unwrap();
            assert_eq!(created.tenant_id(), id);
            assert_eq!(created.revision().number(), 1);
            assert_eq!(created.metadata(), &original);
        }
        let a = registry.get(&ids[0]).await.unwrap().unwrap();
        record_error(
            registry.create(&ids[0], &updated).await,
            RegistryError::DuplicateIdentity,
        );
        let changed = registry
            .replace_metadata(a.revision(), &updated)
            .await
            .unwrap();
        assert_eq!(changed.revision().number(), 2);
        record_error(
            registry.verify_current(a.revision()).await,
            RegistryError::StaleRevision,
        );
        record_error(
            registry.replace_metadata(a.revision(), &original).await,
            RegistryError::StaleRevision,
        );
        let retired = registry.retire(changed.revision()).await.unwrap();
        assert!(!retired.is_active());
        assert_eq!(retired.revision().number(), 3);
        retired.revision().clone()
    })
    .await
    .unwrap();
    drop(registry);

    let second = Authority::new();
    let reopened = reopen(&second, &path).await;
    run_central(second.grant_central().unwrap(), async {
        let records = reopened.list().await.unwrap();
        assert_eq!(records.len(), ids.len());
        for id in &ids {
            let record = reopened.get(id).await.unwrap().unwrap();
            assert_eq!(record.tenant_id(), id);
            if id == &ids[0] {
                assert!(!record.is_active());
                assert_eq!(record.revision(), &old);
                assert_eq!(record.metadata(), &updated);
                assert_eq!(
                    SchoolProfile::from_metadata(record.metadata()),
                    updated_profile
                );
                record_error(
                    reopened.verify_current(&old).await,
                    RegistryError::StaleRevision,
                );
                record_error(
                    reopened.create(id, &original).await,
                    RegistryError::DuplicateIdentity,
                );
            } else {
                assert!(record.is_active());
                assert_eq!(record.revision().number(), 1);
                assert_eq!(record.metadata(), &original);
                assert_eq!(
                    SchoolProfile::from_metadata(record.metadata()),
                    original_profile
                );
            }
        }
        let bound = BoundRegistry::new(&second.verifier(), reopened);
        assert_eq!(lookup_tenant(&bound, &ids[0]).await.unwrap(), None);
        assert_eq!(
            lookup_tenant(&bound, &ids[1]).await.unwrap(),
            Some(ids[1].clone())
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn registry_operations_reject_unscoped_tenant_and_foreign_central_callers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("central.sqlite");
    let issuer = Authority::new();
    let foreign = Authority::new();
    // Unauthorized setup must not create even an empty file.
    let result = SqliteRegistry::create_sqlite(&issuer.verifier(), &path).await;
    assert_eq!(
        result.err().unwrap().downcast_ref::<ScopeError>(),
        Some(&ScopeError::Missing)
    );
    assert!(!path.exists());

    let registry = create(&issuer, &path).await;
    let a = TenantId::from_key("a").unwrap();
    let b = TenantId::from_key("b").unwrap();
    let metadata = TenantMetadata::default();
    issuer.activate(&a).unwrap();
    let row = run_central(
        issuer.grant_central().unwrap(),
        registry.create(&a, &metadata),
    )
    .await
    .unwrap()
    .unwrap();
    let generator = ConstantGenerator {
        id: b.clone(),
        calls: AtomicUsize::new(0),
    };
    scope_error(registry.list().await, ScopeError::Missing);
    scope_error(
        registry
            .create_generated(&generator, None, &metadata, 1)
            .await,
        ScopeError::Missing,
    );
    scope_error(registry.retire(row.revision()).await, ScopeError::Missing);

    let grant = issuer
        .grant_tenant(issuer.verifier().snapshot_tenant(&a).unwrap())
        .unwrap();
    run_tenant(grant, async {
        scope_error(registry.get(&a).await, ScopeError::Conflict);
        scope_error(registry.create(&b, &metadata).await, ScopeError::Conflict);
        scope_error(
            registry.verify_current(row.revision()).await,
            ScopeError::Conflict,
        );
    })
    .await
    .unwrap();
    run_central(foreign.grant_central().unwrap(), async {
        scope_error(registry.list().await, ScopeError::Conflict);
        scope_error(
            registry.replace_metadata(row.revision(), &metadata).await,
            ScopeError::Conflict,
        );
        scope_error(
            registry
                .create_generated(&generator, None, &metadata, 1)
                .await,
            ScopeError::Conflict,
        );
    })
    .await
    .unwrap();
    assert_eq!(generator.calls.load(Ordering::Relaxed), 0);
    run_central(issuer.grant_central().unwrap(), async {
        assert_eq!(registry.list().await.unwrap(), vec![row]);
        assert!(registry.get(&b).await.unwrap().is_none());
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn independent_registry_handles_race_allocation_and_revision_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("central.sqlite");
    let first = Authority::new();
    let second = Authority::new();
    let a = create(&first, &path).await;
    let b = reopen(&second, &path).await;
    let id = TenantId::from_key("shared").unwrap();
    let metadata = TenantMetadata::default();
    let (left, right) = tokio::join!(
        run_central(first.grant_central().unwrap(), a.create(&id, &metadata)),
        run_central(second.grant_central().unwrap(), b.create(&id, &metadata))
    );
    let (left, right) = (left.unwrap(), right.unwrap());
    let row = match (left, right) {
        (Ok(row), Err(error)) | (Err(error), Ok(row)) => {
            assert_eq!(
                error.downcast_ref::<RegistryError>(),
                Some(&RegistryError::DuplicateIdentity)
            );
            row
        }
        other => panic!("exactly one allocation must commit: {other:?}"),
    };
    let change_a = TenantMetadata::new(json!({"name": "A"})).unwrap();
    let change_b = TenantMetadata::new(json!({"name": "B"})).unwrap();
    let (left, right) = tokio::join!(
        run_central(
            first.grant_central().unwrap(),
            a.replace_metadata(row.revision(), &change_a)
        ),
        run_central(
            second.grant_central().unwrap(),
            b.replace_metadata(row.revision(), &change_b)
        )
    );
    let latest = match (left.unwrap(), right.unwrap()) {
        (Ok(row), Err(error)) | (Err(error), Ok(row)) => {
            assert_eq!(
                error.downcast_ref::<RegistryError>(),
                Some(&RegistryError::StaleRevision)
            );
            row
        }
        other => panic!("exactly one revision must commit: {other:?}"),
    };
    assert_eq!(latest.revision().number(), 2);
    run_central(second.grant_central().unwrap(), async {
        assert_eq!(b.get(&id).await.unwrap(), Some(latest.clone()));
        record_error(
            b.verify_current(row.revision()).await,
            RegistryError::StaleRevision,
        );
        b.verify_current(latest.revision()).await.unwrap();
    })
    .await
    .unwrap();
    let rotated = run_central(first.grant_central().unwrap(), a.rotate(latest.revision()))
        .await
        .unwrap()
        .unwrap();
    run_central(second.grant_central().unwrap(), async {
        record_error(
            b.retire(latest.revision()).await,
            RegistryError::StaleRevision,
        );
        record_error(
            b.verify_current(latest.revision()).await,
            RegistryError::StaleRevision,
        );
        b.verify_current(rotated.revision()).await.unwrap();
        assert_eq!(b.list().await.unwrap(), vec![rotated]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn same_id_and_revision_from_another_store_cannot_mutate_or_validate() {
    let dir = tempfile::tempdir().unwrap();
    let issuer = Authority::new();
    let a = create(&issuer, &dir.path().join("a.sqlite")).await;
    let b = create(&issuer, &dir.path().join("b.sqlite")).await;
    let id = TenantId::from_key("equal").unwrap();
    let metadata = TenantMetadata::default();
    run_central(issuer.grant_central().unwrap(), async {
        let left = a.create(&id, &metadata).await.unwrap();
        let right = b.create(&id, &metadata).await.unwrap();
        assert_ne!(left.revision(), right.revision());
        record_error(
            b.verify_current(left.revision()).await,
            RegistryError::ForeignStore,
        );
        record_error(b.retire(left.revision()).await, RegistryError::ForeignStore);
        assert_eq!(b.get(&id).await.unwrap(), Some(right));
    })
    .await
    .unwrap();
}

struct ConstantGenerator {
    id: TenantId,
    calls: AtomicUsize,
}

impl TenantIdGenerator for ConstantGenerator {
    fn generate(&self) -> Result<TenantId, RegistryError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(self.id.clone())
    }
}

struct SequenceGenerator(AtomicUsize);

impl TenantIdGenerator for SequenceGenerator {
    fn generate(&self) -> Result<TenantId, RegistryError> {
        let id = if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
            "taken"
        } else {
            "fresh"
        };
        TenantId::from_key(id).map_err(|_| RegistryError::InvalidIdentity)
    }
}

#[tokio::test]
async fn generated_keys_preserve_supplied_keys_and_bound_collision_retries() {
    let dir = tempfile::tempdir().unwrap();
    let issuer = Authority::new();
    let registry = create(&issuer, &dir.path().join("central.sqlite")).await;
    let taken = TenantId::from_key("taken").unwrap();
    let original = TenantMetadata::new(json!({"name": "original"})).unwrap();
    let new = TenantMetadata::new(json!({"name": "new"})).unwrap();
    let constant = ConstantGenerator {
        id: taken.clone(),
        calls: AtomicUsize::new(0),
    };
    run_central(issuer.grant_central().unwrap(), async {
        let original_row = registry.create(&taken, &original).await.unwrap();
        record_error(
            registry.create_generated(&constant, None, &new, 0).await,
            RegistryError::InvalidGenerator,
        );
        record_error(
            registry.create_generated(&constant, None, &new, 17).await,
            RegistryError::InvalidGenerator,
        );
        assert_eq!(constant.calls.load(Ordering::Relaxed), 0);
        record_error(
            registry.create_generated(&constant, None, &new, 3).await,
            RegistryError::CollisionLimit,
        );
        assert_eq!(constant.calls.load(Ordering::Relaxed), 3);
        assert_eq!(registry.get(&taken).await.unwrap(), Some(original_row));
        let sequence = SequenceGenerator(AtomicUsize::new(0));
        let generated = registry
            .create_generated(&sequence, None, &new, 2)
            .await
            .unwrap();
        assert_eq!(generated.tenant_id(), &TenantId::from_key("fresh").unwrap());
        assert_eq!(sequence.0.load(Ordering::Relaxed), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn generated_duplicate_race_has_one_winner_and_no_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("central.sqlite");
    let first = Authority::new();
    let second = Authority::new();
    let a = create(&first, &path).await;
    let b = reopen(&second, &path).await;
    let generator = ConstantGenerator {
        id: TenantId::from_key("collision").unwrap(),
        calls: AtomicUsize::new(0),
    };
    let left_metadata = TenantMetadata::new(json!({"name": "left"})).unwrap();
    let right_metadata = TenantMetadata::new(json!({"name": "right"})).unwrap();
    let (left, right) = tokio::join!(
        run_central(
            first.grant_central().unwrap(),
            a.create_generated(&generator, None, &left_metadata, 1)
        ),
        run_central(
            second.grant_central().unwrap(),
            b.create_generated(&generator, None, &right_metadata, 1)
        )
    );
    let winner = match (left.unwrap(), right.unwrap()) {
        (Ok(row), Err(error)) | (Err(error), Ok(row)) => {
            assert_eq!(
                error.downcast_ref::<RegistryError>(),
                Some(&RegistryError::CollisionLimit)
            );
            row
        }
        other => panic!("exactly one generated allocation must commit: {other:?}"),
    };
    assert_eq!(generator.calls.load(Ordering::Relaxed), 2);
    run_central(first.grant_central().unwrap(), async {
        assert_eq!(a.list().await.unwrap(), vec![winner]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_generator_forms_are_valid_and_persist_with_namespace() {
    let dir = tempfile::tempdir().unwrap();
    let issuer = Authority::new();
    let registry = create(&issuer, &dir.path().join("central.sqlite")).await;
    let namespace: TenantNamespace = "generated".parse().unwrap();
    let strategies = [
        BuiltinIdGenerator::Uuid,
        BuiltinIdGenerator::UuidV7,
        BuiltinIdGenerator::Ulid,
        BuiltinIdGenerator::RandomInteger,
        BuiltinIdGenerator::RandomString { length: 32 },
        BuiltinIdGenerator::RandomHex { bytes: 16 },
    ];
    let metadata = TenantMetadata::default();
    run_central(issuer.grant_central().unwrap(), async {
        for strategy in strategies {
            let record = registry
                .create_generated(&strategy, Some(&namespace), &metadata, 3)
                .await
                .unwrap();
            let id = record.tenant_id();
            assert_eq!(id.namespace(), Some(&namespace));
            let value = id.as_str();
            match strategy {
                BuiltinIdGenerator::Uuid | BuiltinIdGenerator::UuidV7 => {
                    assert_eq!(id.key_kind(), &TenantKeyKind::Uuid);
                    let version = if strategy == BuiltinIdGenerator::Uuid {
                        4
                    } else {
                        7
                    };
                    assert_eq!(value.parse::<Uuid>().unwrap().get_version_num(), version);
                }
                BuiltinIdGenerator::Ulid => {
                    assert_eq!(id.key_kind(), &TenantKeyKind::Ulid);
                    assert_eq!(value.parse::<Ulid>().unwrap().to_string(), value);
                }
                BuiltinIdGenerator::RandomInteger => {
                    assert_eq!(id.key_kind(), &TenantKeyKind::SignedInteger);
                    assert!(value.parse::<i64>().unwrap() >= 0);
                }
                BuiltinIdGenerator::RandomString { .. } => {
                    assert_eq!(id.key_kind(), &TenantKeyKind::Text);
                    assert_eq!(value.len(), 32);
                    assert!(value.bytes().all(|byte| byte.is_ascii_alphanumeric()));
                }
                BuiltinIdGenerator::RandomHex { .. } => {
                    assert_eq!(id.key_kind(), &TenantKeyKind::Text);
                    assert_eq!(value.len(), 32);
                    assert!(
                        value
                            .bytes()
                            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                    );
                }
            }
            assert_eq!(registry.get(id).await.unwrap(), Some(record));
        }
        for invalid in [
            BuiltinIdGenerator::RandomString { length: 0 },
            BuiltinIdGenerator::RandomString { length: 257 },
            BuiltinIdGenerator::RandomHex { bytes: 129 },
        ] {
            record_error(
                registry
                    .create_generated(&invalid, None, &metadata, 1)
                    .await,
                RegistryError::InvalidGenerator,
            );
        }
        assert_eq!(registry.list().await.unwrap().len(), strategies.len());
    })
    .await
    .unwrap();
}

fn raw_connection(path: &Path) -> laravel::Result<Connection> {
    let mut config = Database::default();
    config.add_connection(
        "fixture",
        ConnectionConfig::sqlite(SqliteOptions::new().filename(path)),
    );
    DatabaseManager::new(&config, ".").connection("fixture")
}

#[tokio::test]
async fn invalid_metadata_and_corrupted_rows_fail_closed_without_modifying_neighbors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("central.sqlite");
    let issuer = Authority::new();
    let registry = create(&issuer, &path).await;
    for bad in [
        "no json",
        "[]",
        "null",
        "{\"revision\": 2}",
        "{\"ID\": 1}",
        "{\"__internal\": 3}",
    ] {
        assert_eq!(
            TenantMetadata::parse(bad),
            Err(RegistryError::InvalidMetadata)
        );
    }
    assert_eq!(
        TenantMetadata::new(json!({"large": "x".repeat(65_536)})),
        Err(RegistryError::InvalidMetadata)
    );
    let a = TenantId::from_key("a").unwrap();
    let b = TenantId::from_key("b").unwrap();
    let metadata =
        TenantMetadata::parse("{\"profile\":{\"id\":1},\"label\":\"School A\"}").unwrap();
    let other = run_central(issuer.grant_central().unwrap(), async {
        registry.create(&a, &metadata).await.unwrap();
        registry
            .create(&b, &TenantMetadata::default())
            .await
            .unwrap()
    })
    .await
    .unwrap();

    // Deliberate synthetic corruption through a separate native connection.
    // Production application code must never expose the registry database this way.
    let raw = raw_connection(&path).unwrap();
    raw.query("UPDATE tenancy_registry SET revision = ? WHERE identity = ?")
        .bind(i64::MAX)
        .bind(a.canonical_bytes())
        .update()
        .await
        .unwrap();
    run_central(issuer.grant_central().unwrap(), async {
        let exhausted = registry.get(&a).await.unwrap().unwrap();
        record_error(
            registry.rotate(exhausted.revision()).await,
            RegistryError::RevisionExhausted,
        );
        assert_eq!(registry.get(&a).await.unwrap(), Some(exhausted));
    })
    .await
    .unwrap();
    raw.query("UPDATE tenancy_registry SET metadata = ? WHERE identity = ?")
        .bind("{malformed")
        .bind(a.canonical_bytes())
        .update()
        .await
        .unwrap();
    run_central(issuer.grant_central().unwrap(), async {
        record_error(registry.get(&a).await, RegistryError::CorruptRecord);
        record_error(registry.list().await, RegistryError::CorruptRecord);
        assert_eq!(registry.get(&b).await.unwrap(), Some(other));
    })
    .await
    .unwrap();
}
