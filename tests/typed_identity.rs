mod support;

use support::{authority, grant};

use std::{
    collections::HashSet,
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use laravel::Application;
use laravel::config::Env;
use laravel::config::database::ConnectionConfig;
use laravel::container::Inject;
use laravel::db::DatabaseManager;
use laravel::http::Request;
use laravel::model::model;
use laravel::str::{Ulid, Uuid};
use laravel::testing::MakesHttpRequests;
use rust_tenancy_lab::http::{ResolveTenant, TenantAuthorizer};
use rust_tenancy_lab::{
    Authority, BoundRegistry, InvalidTenantId, LookupError, ModelRegistry, ModelRegistryError,
    ScopeError, TenantDomain, TenantId, TenantKey, TenantKeyKind, TenantModel, TenantModelSource,
    TenantNamespace, current_tenant, lookup_tenant, require_central, require_tenant, run_central,
    run_tenant, tenant_domain_id, tenant_model_id,
};

#[test]
fn canonical_keys_distinguish_kind_namespace_and_custom_tag() {
    let campus: TenantNamespace = "campus".parse().unwrap();
    let district: TenantNamespace = "district".parse().unwrap();
    let signed = TenantId::from_key(&42_i64).unwrap();
    let uuid: Uuid = "123e4567-e89b-12d3-a456-426614174000".parse().unwrap();
    let ulid: Ulid = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
    let ids = [
        "42".parse().unwrap(),
        signed.clone(),
        TenantId::from_key(&42_u64).unwrap(),
        TenantId::custom("school.key", "42").unwrap(),
        TenantId::custom("district.key", "42").unwrap(),
        signed.clone().with_namespace(&campus).unwrap(),
        signed.clone().with_namespace(&district).unwrap(),
        TenantId::from_key(&uuid).unwrap(),
        uuid.to_string().parse().unwrap(),
        TenantId::from_key(&ulid).unwrap(),
        ulid.to_string().parse().unwrap(),
    ];
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
    assert_eq!(
        ids.iter()
            .map(TenantId::canonical_bytes)
            .collect::<HashSet<_>>()
            .len(),
        ids.len()
    );
    assert_eq!(signed, TenantId::from_key(&42_i16).unwrap());
    assert_eq!(
        signed.canonical_bytes(),
        TenantId::from_key(&42_i128).unwrap().canonical_bytes()
    );
    assert_eq!(signed.key_kind(), &TenantKeyKind::SignedInteger);
    assert_eq!(
        signed.clone().with_namespace(&campus).unwrap().namespace(),
        Some(&campus)
    );
    assert_eq!(
        signed
            .with_namespace(&campus)
            .unwrap()
            .with_namespace(&district),
        Err(InvalidTenantId)
    );
    // Distinct components must not collide at concatenation boundaries.
    assert_ne!(
        TenantId::custom("a", "bc").unwrap().canonical_bytes(),
        TenantId::custom("ab", "c").unwrap().canonical_bytes()
    );
}

#[test]
fn strict_route_parsing_round_trips_supported_keys_and_rejects_aliases() {
    for value in [i64::MIN, -1, 0, 1, i64::MAX] {
        assert_eq!(
            TenantId::parse_key::<i64>(&value.to_string()),
            TenantId::from_key(&value)
        );
    }
    assert_eq!(
        TenantId::parse_key::<u64>(&u64::MAX.to_string()),
        TenantId::from_key(&u64::MAX)
    );
    for invalid in ["01", "+1", "-0", " 1", "1 ", "9223372036854775808"] {
        assert_eq!(TenantId::parse_key::<i64>(invalid), Err(InvalidTenantId));
    }
    assert_eq!(TenantId::parse_key::<u64>("-1"), Err(InvalidTenantId));
    let string = String::from("01");
    assert_eq!(
        TenantId::parse_key::<String>(&string),
        TenantId::from_key(&string)
    );
    let uuid: Uuid = "123e4567-e89b-12d3-a456-426614174000".parse().unwrap();
    assert_eq!(
        TenantId::parse_key::<Uuid>(&uuid.to_string()),
        TenantId::from_key(&uuid)
    );
    assert_eq!(
        TenantId::parse_key::<Uuid>(&uuid.to_string().to_uppercase()),
        Err(InvalidTenantId)
    );
    let ulid: Ulid = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
    assert_eq!(
        TenantId::parse_key::<Ulid>(&ulid.to_string()),
        TenantId::from_key(&ulid)
    );
    assert_eq!(TenantId::parse_key::<Uuid>("invalid"), Err(InvalidTenantId));
    assert_eq!(TenantId::parse_key::<Ulid>("invalid"), Err(InvalidTenantId));
    for value in ["", " a", "a\0b", "a\nb", &"x".repeat(257)] {
        assert_eq!(TenantId::from_key(value), Err(InvalidTenantId));
    }
    assert!(TenantId::from_key("é".repeat(128).as_str()).is_ok());
    assert_eq!(
        TenantId::from_key("é".repeat(129).as_str()),
        Err(InvalidTenantId)
    );
    for invalid in ["", "0namespace", "UPPER", "a/b", "a b", &"a".repeat(65)] {
        assert_eq!(invalid.parse::<TenantNamespace>(), Err(InvalidTenantId));
        assert_eq!(TenantId::custom(invalid, "42"), Err(InvalidTenantId));
    }
}

struct SchoolKey(String);

impl TenantKey for SchoolKey {
    fn to_tenant_id(&self) -> Result<TenantId, InvalidTenantId> {
        TenantId::custom("school.registration", &self.0)
    }
}

struct School {
    registration: SchoolKey,
}

impl TenantModel for School {
    type Key = SchoolKey;

    fn tenant_key(&self) -> &Self::Key {
        &self.registration
    }
}

struct SchoolDomain {
    hostname: String,
    school_registration: SchoolKey,
}

impl TenantDomain for SchoolDomain {
    type Key = SchoolKey;

    fn domain(&self) -> &str {
        &self.hostname
    }

    fn tenant_key(&self) -> &Self::Key {
        &self.school_registration
    }
}

#[test]
fn application_owned_records_share_explicit_canonical_mapping() {
    let namespace: TenantNamespace = "education".parse().unwrap();
    let school = School {
        registration: SchoolKey("A-007".into()),
    };
    let domain = SchoolDomain {
        hostname: "school.example.test".into(),
        school_registration: SchoolKey("A-007".into()),
    };
    assert_eq!(domain.domain(), "school.example.test");
    let id = tenant_model_id(&school, Some(&namespace)).unwrap();
    assert_eq!(tenant_domain_id(&domain, Some(&namespace)), Ok(id.clone()));
    assert_ne!(id, tenant_model_id(&school, None).unwrap());
    let wrong_domain = SchoolDomain {
        hostname: domain.hostname,
        school_registration: SchoolKey("A-008".into()),
    };
    assert_ne!(tenant_domain_id(&wrong_domain, Some(&namespace)), Ok(id));
    assert_eq!(
        tenant_model_id(
            &School {
                registration: SchoolKey(String::new()),
            },
            Some(&namespace)
        ),
        Err(InvalidTenantId)
    );
}

struct StringModel(String);

impl TenantModel for StringModel {
    type Key = String;

    fn tenant_key(&self) -> &Self::Key {
        &self.0
    }
}

struct ModelSource {
    result: String,
    calls: Arc<AtomicUsize>,
}

impl TenantModelSource for ModelSource {
    type Model = StringModel;
    type Error = Infallible;

    async fn find_model(&self, _: &TenantId) -> Result<Option<StringModel>, Infallible> {
        require_central().unwrap();
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(Some(StringModel(self.result.clone())))
    }
}

#[tokio::test]
async fn model_registry_rejects_wrong_type_namespace_and_invalid_records() {
    let issuer = authority(&[]);
    let namespace: TenantNamespace = "schools".parse().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let registry = |result: &str| {
        BoundRegistry::new(
            &issuer.verifier(),
            ModelRegistry::new(
                ModelSource {
                    result: result.to_owned(),
                    calls: calls.clone(),
                },
                Some(namespace.clone()),
            ),
        )
    };
    let text = TenantId::from_key("42")
        .unwrap()
        .with_namespace(&namespace)
        .unwrap();
    let number = TenantId::from_key(&42_i64)
        .unwrap()
        .with_namespace(&namespace)
        .unwrap();
    let correct = registry("42");
    let invalid = registry("");
    assert_eq!(
        lookup_tenant(&correct, &text).await,
        Err(LookupError::Scope(ScopeError::Missing))
    );
    run_central(issuer.grant_central().unwrap(), async {
        assert_eq!(lookup_tenant(&correct, &text).await, Ok(Some(text.clone())));
        assert_eq!(
            lookup_tenant(&correct, &number).await,
            Err(LookupError::MismatchedTenant)
        );
        assert_eq!(
            lookup_tenant(&invalid, &text).await,
            Err(LookupError::Backend(ModelRegistryError::InvalidModel(
                InvalidTenantId
            )))
        );
        let wrong_namespace = "42".parse().unwrap();
        assert_eq!(lookup_tenant(&correct, &wrong_namespace).await, Ok(None));
    })
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn same_payload_tenants_have_separate_authority_and_generations() {
    let issuer = Authority::new();
    let text = TenantId::from_key("42").unwrap();
    let number = TenantId::from_key(&42_i64).unwrap();
    issuer.activate(&text).unwrap();
    issuer.activate(&number).unwrap();
    let stale_text = grant(&issuer, &text);
    let number_grant = grant(&issuer, &number);
    issuer.retire(&text).unwrap();
    issuer.activate(&text).unwrap();
    assert_eq!(
        run_tenant(stale_text, async { unreachable!() }).await,
        Err::<(), _>(ScopeError::Stale)
    );
    run_tenant(number_grant, async {
        assert_eq!(current_tenant(), Ok(number.clone()));
        assert_eq!(require_tenant(&text), Err(ScopeError::Conflict));
        assert_eq!(
            run_tenant(grant(&issuer, &text), async { unreachable!() }).await,
            Err::<(), _>(ScopeError::Conflict)
        );
    })
    .await
    .unwrap();
    run_tenant(grant(&issuer, &text), async {
        assert_eq!(require_tenant(&number), Err(ScopeError::Conflict));
    })
    .await
    .unwrap();
}

// Actual Laravel Rust model with a non-default key column.
#[model(table = "schools", connection = "registry")]
pub struct NativeSchool {
    #[key]
    pub school_number: i64,
    pub name: String,
}

impl TenantModel for NativeSchool {
    type Key = i64;

    fn tenant_key(&self) -> &Self::Key {
        &self.school_number
    }
}

struct NativeSource;

impl TenantModelSource for NativeSource {
    type Model = NativeSchool;
    type Error = laravel::Error;

    async fn find_model(&self, id: &TenantId) -> laravel::Result<Option<NativeSchool>> {
        require_central()?;
        if id.key_kind() != &TenantKeyKind::SignedInteger {
            return Ok(None);
        }
        NativeSchool::find(id.as_str().parse::<i64>()?).await
    }
}

struct TypedPolicy {
    authorized: TenantId,
    calls: Arc<AtomicUsize>,
}

impl TenantAuthorizer for TypedPolicy {
    async fn allows(&self, _: &Request, tenant: &TenantId) -> laravel::Result<bool> {
        require_central()?;
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(tenant == &self.authorized)
    }
}

#[tokio::test]
async fn typed_route_resolves_native_model_without_admitting_text_aliases() {
    let issuer = Authority::new();
    let namespace: TenantNamespace = "schools".parse().unwrap();
    let number = TenantId::from_key(&42_i64)
        .unwrap()
        .with_namespace(&namespace)
        .unwrap();
    let text = TenantId::from_key("42")
        .unwrap()
        .with_namespace(&namespace)
        .unwrap();
    issuer.activate(&number).unwrap();
    issuer.activate(&text).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let policy_calls = calls.clone();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("registry.sqlite");
    let app = Application::configure()
        .replace_env(Env::default())
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                // Trusted fixture setup, separate from tenant resolution.
                router.get("/seed", move |manager: Inject<DatabaseManager>| {
                    let path = path.clone();
                    async move {
                        manager.add_connection(
                            "registry",
                            ConnectionConfig::sqlite(
                                laravel::config::database::SqliteOptions::new()
                                    .filename(&path)
                                    .create_if_missing(true),
                            ),
                        );
                        let connection = manager.connection("registry")?;
                        connection
                            .query("CREATE TABLE schools (school_number INTEGER PRIMARY KEY, name TEXT NOT NULL)")
                            .statement()
                            .await?;
                        connection
                            .query("INSERT INTO schools VALUES (42, 'Fixture school')")
                            .statement()
                            .await?;
                        Ok::<_, laravel::Error>("seeded")
                    }
                });

                let parser_namespace = namespace.clone();
                let expected = number.clone();
                router
                    .prefix("/numbers/{tenant}")
                    .middleware(
                        ResolveTenant::new(
                            issuer.clone(),
                            ModelRegistry::new(NativeSource, Some(namespace.clone())),
                            TypedPolicy {
                                authorized: number.clone(),
                                calls: policy_calls.clone(),
                            },
                        )
                        .with_key_parser(move |value| {
                            TenantId::parse_key::<i64>(value)?.with_namespace(&parser_namespace)
                        }),
                    )
                    .group(|router| {
                        router.get("/records", move || {
                            let expected = expected.clone();
                            async move {
                                assert_eq!(current_tenant(), Ok(expected));
                                "numeric records"
                            }
                        });
                    });
                router
                    .prefix("/text/{tenant}")
                    .middleware(
                        ResolveTenant::new(
                            issuer,
                            ModelRegistry::new(NativeSource, Some(namespace.clone())),
                            TypedPolicy {
                                authorized: number,
                                calls: policy_calls,
                            },
                        )
                        .with_key_parser(move |value| {
                            TenantId::from_key(value)?.with_namespace(&namespace)
                        }),
                    )
                    .group(|router| {
                        router.get("/records", || async { "unexpected text tenant handler" });
                    });
            });
        })
        .create();
    app.get("/seed").await.assert_ok();
    app.get("/numbers/42/records")
        .await
        .assert_ok()
        .assert_see("numeric records");
    app.get("/numbers/042/records").await.assert_not_found();
    app.get("/numbers/+42/records").await.assert_not_found();
    app.get("/text/42/records").await.assert_not_found();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
}

#[tokio::test]
async fn custom_domain_record_requires_exact_owner_namespace_and_current_revision()
-> laravel::Result<()> {
    use rust_tenancy_lab::{
        durable::{DurableAuthority, run_durable_tenant},
        persistent_registry::{SqliteRegistry, TenantMetadata},
    };
    let directory = tempfile::tempdir()?;
    let issuer = Authority::new();
    let namespace: TenantNamespace = "education".parse()?;
    let school = School {
        registration: SchoolKey("A-007".into()),
    };
    let id = tenant_model_id(&school, Some(&namespace))?;
    issuer.activate(&id)?;
    let mut domain = SchoolDomain {
        hostname: "School.Test".into(),
        school_registration: SchoolKey("A-007".into()),
    };
    let (old, fresh) = run_central(issuer.grant_central()?, async {
        let registry = Arc::new(
            SqliteRegistry::create_sqlite(
                &issuer.verifier(),
                directory.path().join("registry.sqlite"),
            )
            .await?,
        );
        let policy = DurableAuthority::new(issuer.clone(), registry.clone())?;
        let first = registry.create(&id, &TenantMetadata::default()).await?;
        let owner = registry
            .replace_domains(first.revision(), &[domain.domain()])
            .await?;
        assert!(policy.observe_record(&first).await.is_err());
        assert!(policy.observe_domain_model(&domain, None).await.is_err());
        let from_domain = policy
            .observe_domain_model(&domain, Some(&namespace))
            .await?;
        assert_eq!(from_domain.revision(), owner.revision());
        let old = policy.authorize(from_domain)?;
        domain.school_registration = SchoolKey("B-009".into());
        assert!(
            policy
                .observe_domain_model(&domain, Some(&namespace))
                .await
                .is_err()
        );
        let next = registry.rotate(owner.revision()).await?;
        assert!(policy.observe_record(&owner).await.is_err());
        let fresh = policy.authorize(policy.observe_record(&next).await?)?;
        Ok::<_, laravel::Error>((old, fresh))
    })
    .await??;
    assert!(run_durable_tenant(old, async { Ok(()) }).await.is_err());
    run_durable_tenant(fresh, async {
        assert_eq!(current_tenant()?, id);
        Ok(())
    })
    .await?;
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
    Ok(())
}
