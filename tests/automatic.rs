mod support;
use laravel::{
    Application,
    config::Env,
    container::Inject,
    http::{Middleware, Next, Request, Response},
    testing::MakesHttpRequests,
    validation::{Rules, Valid, ValidatesRequest},
};
use rust_tenancy_lab::{
    CentralGrant, ScopeError, TenantId, current_tenant, identification::*, lifecycle::*,
    provider::*, require_central,
};
use std::sync::{Arc, Mutex};
use tokio::sync::{Barrier, OwnedRwLockReadGuard, RwLock};

#[derive(Clone, Default)]
struct Trace(Arc<Mutex<Vec<(&'static str, String)>>>);
impl Trace {
    fn log(&self, event: &'static str, id: &TenantId) {
        self.0.lock().unwrap().push((event, id.as_str().to_owned()));
    }
    fn scoped(&self, event: &'static str) -> TenantId {
        let id = current_tenant().unwrap();
        self.log(event, &id);
        id
    }
    fn take(&self, owner: &str) -> Vec<&'static str> {
        std::mem::take(&mut *self.0.lock().unwrap())
            .into_iter()
            .map(|(event, id)| {
                assert_eq!(id, owner);
                event
            })
            .collect()
    }
}
struct Permit(Trace, TenantId);
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.log("release", &self.1);
    }
}

#[derive(Clone)]
struct LabDirectory {
    binding: Arc<RwLock<Observation>>,
    before_admit: Option<(Arc<Barrier>, Arc<Barrier>)>,
    trace: Trace,
}

struct LabPermit {
    _binding: OwnedRwLockReadGuard<Observation>,
    _trace: Permit,
}

impl Directory for LabDirectory {
    type Permit = LabPermit;

    async fn find(&self, hint: &Hint, _: &[&str]) -> Result<Vec<Observation>, Failure> {
        require_central().unwrap();
        if *hint != Hint::Column("id", "a".into()) {
            return Ok(Vec::new());
        }
        let owner = self.binding.read().await.clone();
        self.trace.log("lookup", &owner.id);
        Ok(vec![owner])
    }

    async fn admit(&self, hints: &[Hint], owner: &Observation) -> Result<LabPermit, Failure> {
        require_central().unwrap();
        if let Some((arrived, proceed)) = &self.before_admit {
            arrived.wait().await;
            proceed.wait().await;
        }
        let binding = self.binding.clone().read_owned().await;
        if hints != [Hint::Column("id", "a".into())] || *binding != *owner {
            return Err(Failure::Rejected);
        }
        self.trace.log("admit", &owner.id);
        Ok(LabPermit {
            _binding: binding,
            _trace: Permit(self.trace.clone(), owner.id.clone()),
        })
    }
}
impl Directory for Trace {
    type Permit = Permit;
    async fn find(&self, h: &Hint, _: &[&str]) -> Result<Vec<Observation>, Failure> {
        require_central().unwrap();
        let Hint::Column("id", key) = h else {
            return Err(Failure::Rejected);
        };
        let id = key.parse().map_err(|_| Failure::Rejected)?;
        self.log("lookup", &id);
        Ok(vec![Observation {
            id,
            revision: 1,
            related: Default::default(),
        }])
    }
    async fn admit(&self, hints: &[Hint], owner: &Observation) -> Result<Permit, Failure> {
        require_central().unwrap();
        assert_eq!(owner.revision, 1);
        assert!(hints == [Hint::Column("id", owner.id.as_str().to_owned())]);
        self.log("admit", &owner.id);
        Ok(Permit(self.clone(), owner.id.clone()))
    }
}
impl Policy for Trace {
    async fn tenant(&self, r: &Request, id: &TenantId) -> laravel::Result<bool> {
        require_central()?;
        assert!(r.current_route().is_none());
        self.log("membership", id);
        Ok(r.header("x-fixture") == Some(id.as_str()))
    }
}
struct NoInstall;
impl CentralSchema for NoInstall {
    async fn authorize(&self) -> laravel::Result<CentralGrant> {
        Err(ScopeError::Conflict.into())
    }
    async fn inspect(&self) -> laravel::Result<Layout> {
        panic!("unauthorized")
    }
    async fn apply(&self, _: Migration) -> laravel::Result<()> {
        panic!("unauthorized")
    }
}
struct Startup(Trace, TenantId);
impl Bootstrapper for Trace {
    fn name(&self) -> &'static str {
        "per-request"
    }
    fn prepare(&self, id: &TenantId) -> laravel::Result<Box<dyn Activation>> {
        Ok(Box::new(Startup(self.clone(), id.clone())))
    }
}
impl Activation for Startup {
    fn start(&mut self) -> Start<'_> {
        Box::pin(async move {
            assert_eq!(self.0.scoped("start"), self.1);
            match self.1.as_str() {
                "fail" => Err(ScopeError::Unavailable.into()),
                "wait" => std::future::pending().await,
                _ => Ok(()),
            }
        })
    }
    fn revert(self: Box<Self>) -> laravel::Result<()> {
        self.0.log("revert", &self.1);
        Ok(())
    }
}
struct Bound(Trace);
impl Middleware for Bound {
    async fn handle(&self, mut r: Request, next: Next) -> laravel::Result<Response> {
        let id = self.0.scoped("route");
        assert_eq!(r.current_route().unwrap().uri(), "/records/{key}");
        let key: String = r.route_as("key")?;
        assert_eq!(id.as_str(), key);
        self.0.scoped("binding");
        r.extensions_mut().insert(self.0.clone());
        let response = next.run(r).await;
        assert_eq!(self.0.scoped("return"), id);
        Ok(response)
    }
}

#[laravel::input]
struct Form {
    #[validate(required, max_length(4))]
    value: String,
}
impl ValidatesRequest for Form {
    async fn authorize(r: &Request) -> laravel::Result<bool> {
        let id = r.extension::<Trace>().unwrap().scoped("authorize");
        Ok(r.header("x-action") == Some(id.as_str()))
    }
    async fn rules(&self, r: &Request, rules: Rules) -> laravel::Result<Rules> {
        r.extension::<Trace>().unwrap().scoped("validate");
        Ok(rules)
    }
}
struct Service(TenantId, Trace, Option<Arc<Barrier>>);
async fn handler(s: Inject<Service>, Valid(form): Valid<Form>) -> String {
    assert_eq!(s.1.scoped("handler"), s.0);
    if let Some(pair) = &s.2 {
        pair.wait().await;
    }
    tokio::task::yield_now().await;
    assert_eq!(current_tenant().unwrap(), s.0);
    assert_eq!(
        tokio::spawn(async { current_tenant() }).await.unwrap(),
        Err(ScopeError::Missing)
    );
    format!("owner-{}-{}", s.0.as_str(), form.value)
}
fn application(trace: Trace, pair: Option<Arc<Barrier>>) -> Application {
    application_with_directory(trace.clone(), pair, trace, None)
}

struct TenantGlobal(Trace);
impl Middleware for TenantGlobal {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        self.0.scoped("global");
        Ok(next.run(request).await)
    }
}

fn application_with_directory(
    trace: Trace,
    pair: Option<Arc<Barrier>>,
    directory: impl Directory,
    cleanup_binding: Option<Arc<RwLock<Observation>>>,
) -> Application {
    let issuer = support::authority(&["a", "b", "fail", "wait"]);
    let pipeline = Pipeline::new(issuer.verifier(), vec![Box::new(trace.clone())])
        .unwrap()
        .listen(move |_, event| {
            if let Some(binding) = &cleanup_binding
                && event == Event::Ended
            {
                assert!(
                    binding.try_write().is_err(),
                    "permit released before cleanup"
                );
            }
            Ok(())
        });
    let config = Config {
        entries: vec!["entry.test".into()],
        routes: vec![Route::new("/records/{key}", Mode::Tenant, Host::Entry)],
        ..Default::default()
    };
    let gateway = Gateway::new(issuer, directory, trace.clone(), config, pipeline).unwrap();
    let service = trace.clone();
    let global = trace.clone();
    Application::configure()
        .replace_env(Env::default())
        .with_providers(move |p| {
            p.add(TenancyProvider::new(gateway, NoInstall));
        })
        .with_middleware(move |mw, _| {
            mw.trust_hosts(["entry.test"]);
            mw.append(TenantGlobal(global));
        })
        .with_services(move |services| {
            services.bind(move |_| {
                let t = service.clone();
                let pair = pair.clone();
                async move { Ok(Service(t.scoped("service"), t, pair)) }
            });
        })
        .with_routing(move |r, _| {
            r.routes(move |router| {
                router
                    .post("/records/{key}", handler)
                    .middleware(Bound(trace));
            });
        })
        .create()
}

async fn served_request(
    router: laravel::axum::Router,
    key: &str,
    forwarded: bool,
) -> laravel::axum::http::StatusCode {
    use laravel::axum::{body::Body, http};
    let mut request = http::Request::builder()
        .method("POST")
        .uri(format!("/records/{key}"))
        .header("host", "entry.test")
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .header("x-fixture", key)
        .header("x-action", key);
    if forwarded {
        request = request.header("x-forwarded-host", "other.test");
    }
    let request = request.body(Body::from(r#"{"value":"ok"}"#)).unwrap();
    tower::ServiceExt::oneshot(router, request)
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn served_router_rejects_raw_forwarding_and_scopes_global_middleware() {
    let trace = Trace::default();
    let router = strict_router(application(trace.clone(), None))
        .await
        .unwrap();
    assert_eq!(served_request(router.clone(), "a", true).await, 400);
    assert!(trace.take("a").is_empty());

    assert_eq!(served_request(router.clone(), "a", false).await, 200);
    let events = trace.take("a");
    assert!(events.starts_with(&[
        "lookup",
        "membership",
        "lookup",
        "admit",
        "start",
        "global",
        "route",
        "binding",
    ]));
    assert!(events.ends_with(&["handler", "return", "revert", "release"]));

    assert_eq!(served_request(router, "fail", false).await, 503);
    assert_eq!(
        trace.take("fail"),
        [
            "lookup",
            "membership",
            "lookup",
            "admit",
            "start",
            "revert",
            "release"
        ]
    );
}

#[tokio::test]
async fn shared_directory_fences_reassignment_at_admission_and_through_cleanup() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let trace = Trace::default();
        let arrived = Arc::new(Barrier::new(2));
        let proceed = Arc::new(Barrier::new(2));
        let handler = Arc::new(Barrier::new(2));
        let owner = Observation {
            id: "a".parse().unwrap(),
            revision: 1,
            related: Default::default(),
        };
        let second = LabDirectory {
            binding: Arc::new(RwLock::new(owner.clone())),
            before_admit: None,
            trace: trace.clone(),
        };
        let first = LabDirectory {
            before_admit: Some((arrived.clone(), proceed.clone())),
            ..second.clone()
        };
        let app_a = strict_router(application_with_directory(trace.clone(), None, first, None))
            .await
            .unwrap();
        let app_b = strict_router(application_with_directory(
            trace.clone(),
            Some(handler.clone()),
            second.clone(),
            Some(second.binding.clone()),
        ))
        .await
        .unwrap();

        let stale = tokio::spawn(served_request(app_a, "a", false));
        arrived.wait().await;
        let replacement = Observation {
            id: "b".parse().unwrap(),
            revision: 2,
            related: Default::default(),
        };
        *second.binding.write().await = replacement;
        proceed.wait().await;
        assert_eq!(stale.await.unwrap(), 404);
        assert_eq!(trace.take("a"), ["lookup", "membership", "lookup"]);

        *second.binding.write().await = Observation {
            revision: 3,
            ..owner
        };
        let admitted = tokio::spawn(served_request(app_b, "a", false));
        while !trace
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|(event, _)| *event == "handler")
        {
            tokio::task::yield_now().await;
        }
        assert!(second.binding.try_write().is_err());
        handler.wait().await;
        assert_eq!(admitted.await.unwrap(), 200);
        assert!(
            trace
                .take("a")
                .ends_with(&["handler", "return", "revert", "release"])
        );
        assert!(second.binding.try_write().is_ok());
    })
    .await
    .expect("directory admission test should complete");
}
#[tokio::test]
async fn admission_precedes_route_binding_service_authorization_and_validation() {
    let trace = Trace::default();
    let app = application(trace.clone(), None);
    let request = |key: &str, value: &str, action: &str| {
        app.post(format!("/records/{key}"))
            .json(serde_json::json!({"value":value}))
            .header("accept", "application/json")
            .header("host", "entry.test")
            .header("x-fixture", key)
            .header("x-action", action)
    };
    request("a", "ok", "a")
        .await
        .assert_ok()
        .assert_see("owner-a-ok");
    let events = trace.take("a");
    assert!(
        events.starts_with(&[
            "lookup",
            "membership",
            "lookup",
            "admit",
            "start",
            "global",
            "route",
            "binding"
        ]),
        "{events:?}"
    );
    assert!(
        events.ends_with(&["handler", "return", "revert", "release"]),
        "{events:?}"
    );
    for stage in ["service", "authorize", "validate"] {
        assert!(events.contains(&stage));
    }
    request("b", "longer", "b").await.assert_status(422);
    let events = trace.take("b");
    assert!(events.contains(&"validate") && !events.contains(&"handler"));
    request("a", "ok", "b").await.assert_status(403);
    let events = trace.take("a");
    assert!(events.contains(&"authorize") && !events.contains(&"handler"));
    request("fail", "ok", "fail").await.assert_status(503);
    assert_eq!(
        trace.take("fail"),
        [
            "lookup",
            "membership",
            "lookup",
            "admit",
            "start",
            "revert",
            "release"
        ]
    );
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_thousand_overlapping_requests_use_their_own_scope() {
    let trace = Trace::default();
    let app = application(trace.clone(), Some(Arc::new(Barrier::new(2))));
    app.boot().await.unwrap();
    let request = |key: &str| {
        app.post(format!("/records/{key}"))
            .json(serde_json::json!({"value":"same"}))
            .header("host", "entry.test")
            .header("x-fixture", key)
            .header("x-action", key)
    };
    tokio::time::timeout(std::time::Duration::from_secs(90), async {
        for _ in 0..500 {
            let (a, b) = tokio::join!(async { request("a").await }, async { request("b").await });
            assert_eq!(a.assert_ok().text(), "owner-a-same");
            assert_eq!(b.assert_ok().text(), "owner-b-same");
            assert_eq!(current_tenant(), Err(ScopeError::Missing));
        }
    })
    .await
    .unwrap();
    let log = trace.0.lock().unwrap();
    for key in ["a", "b"] {
        for event in ["handler", "revert", "release"] {
            assert_eq!(
                log.iter()
                    .filter(|(e, id)| *e == event && id == key)
                    .count(),
                500
            );
        }
    }
}

#[tokio::test]
async fn cancellation_during_initialization_reverts_before_permit_release() {
    let trace = Trace::default();
    let app = application(trace.clone(), None);
    app.boot().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::select!{
            _=async {app.post("/records/wait").header("host","entry.test").header("x-fixture","wait").await;}=>panic!("initialization unexpectedly returned"),
            _=async{while !trace.0.lock().unwrap().iter().any(|(e,_)|*e=="start"){tokio::task::yield_now().await;}}=>{}
        }
    }).await.unwrap();
    assert_eq!(
        trace.take("wait"),
        [
            "lookup",
            "membership",
            "lookup",
            "admit",
            "start",
            "revert",
            "release"
        ]
    );
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
}
