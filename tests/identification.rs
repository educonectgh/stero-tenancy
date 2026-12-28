mod support;

use laravel::{
    Application,
    config::Env,
    http::{HeaderValue, Middleware, Next, Request, Response, StatusCode},
    testing::MakesHttpRequests,
};
use rust_tenancy_lab::{
    TenantId, current_tenant, identification::*, lifecycle::Pipeline, require_central,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

struct Catalog(Arc<AtomicBool>);

impl Directory for Catalog {
    type Permit = ();
    async fn find(&self, h: &Hint, relations: &[&str]) -> Result<Vec<Observation>, Failure> {
        require_central().unwrap();
        let id = match h {
            Hint::Domain(s) if s == "a.test" || s == "a.school.test" => "a",
            Hint::Domain(s) if s == "b.test" || s == "conflict.school.test" => "b",
            Hint::Subdomain(s) if s == "a" || s == "conflict" => "a",
            Hint::Subdomain(s) if s == "b" => "b",
            Hint::Column("id", s) if s == "a" || s == "b" => s,
            Hint::Column("slug", s) if s == "alpha" || s == "leak" || s == "shared" => "a",
            Hint::External(s) if s == "acme" || s == "many" => "a",
            Hint::External(s) if s == "hang" => std::future::pending().await,
            _ => return Ok(vec![]),
        };
        let mut row = Observation {
            id: id.parse().unwrap(),
            revision: 1,
            related: relations
                .iter()
                .map(|r| (r.to_string(), format!("{id}-{r}")))
                .collect(),
        };
        if matches!(h, Hint::Column(_,s) if s=="leak") {
            row.related.insert("private".into(), "denied".into());
        }
        if matches!(h,Hint::Column(_,s) if s=="shared")
            || matches!(h,Hint::External(s) if s=="many")
        {
            return Ok(vec![row.clone(), row]);
        }
        Ok(vec![row])
    }
    async fn admit(&self, hints: &[Hint], owner: &Observation) -> Result<(), Failure> {
        require_central().unwrap();
        assert!(!hints.is_empty());
        if self.0.load(Ordering::SeqCst) || owner.revision != 1 {
            return Err(Failure::Rejected);
        }
        Ok(())
    }
}

struct Membership(Arc<AtomicBool>);
impl Policy for Membership {
    async fn tenant(&self, r: &Request, id: &TenantId) -> laravel::Result<bool> {
        require_central().unwrap();
        assert!(r.current_route().is_none());
        if r.header("x-reassign").is_some() {
            self.0.store(true, Ordering::SeqCst);
        }
        Ok(r.header("x-fixture") == Some(id.as_str()))
    }
    async fn central(&self, r: &Request) -> laravel::Result<bool> {
        require_central().unwrap();
        Ok(r.header("x-fixture") == Some("public"))
    }
}

fn config() -> Config {
    use Host::*;
    use Mode::*;
    let mut strip = Route::new("/schools/{key}/list", Tenant, Entry);
    strip.strip = true;
    strip.column = "slug";
    strip.relations = &["plan"];
    let mut both = Route::new("/both", Tenant, Domain);
    both.header = true;
    both.query = true;
    let mut origin = Route::new("/source", Tenant, Entry);
    origin.origin = true;
    let mut external = Route::new("/account", Tenant, Entry);
    external.external = true;
    Config {
        central: vec!["central.test".into()],
        entries: vec!["entry.test".into()],
        origins: vec!["https://a.test".into()],
        suffixes: vec!["school.test".into()],
        header: "x-school".into(),
        query: "school".into(),
        allowed_columns: vec!["id".into(), "slug".into()],
        allowed_relations: vec!["plan".into()],
        timeout: Duration::from_millis(100),
        routes: vec![
            Route::new("/orders", Central, Entry).named("central.orders"),
            Route::new("/org/{school}/orders", Tenant, Entry).named("tenant.orders"),
            strip,
            both,
            origin,
            external,
            Route::new("/domain", Tenant, Domain),
            Route::new("/sub", Tenant, Subdomain),
            Route::new("/either", Tenant, Either),
            Route::new("/keep/{school}", Tenant, Entry),
            Route::new("/central", Central, Entry),
            Route::new("/home", Universal, Domain),
        ],
        ..Default::default()
    }
}

// Laravel's test builder replaces repeated headers. Append a second raw field.
struct Duplicate;
impl Middleware for Duplicate {
    async fn handle(&self, mut r: Request, next: Next) -> laravel::Result<Response> {
        if r.header("x-duplicate").is_some() {
            r.headers_mut()
                .append("x-school", HeaderValue::from_static("a"));
        }
        Ok(next.run(r).await)
    }
}
async fn handler(r: Request) -> String {
    if require_central().is_ok() {
        assert!(r.extension::<Observation>().is_none());
        return "public".into();
    }
    let owner = r.extension::<Observation>().unwrap();
    assert_eq!(current_tenant().unwrap(), owner.id);
    if r.uri().path() == "/schools/alpha/list" {
        assert_eq!(
            r.current_route().unwrap().uri().trim_start_matches('/'),
            "schools/list"
        );
        assert_eq!(r.uri().query(), Some("page=2"));
        assert_eq!(owner.related["plan"], "a-plan");
    } else {
        assert!(owner.related.is_empty());
    }
    if r.uri().path().starts_with("/keep/") || r.uri().path().starts_with("/org/") {
        assert_eq!(
            r.current_route().unwrap().param("school"),
            Some(owner.id.as_str())
        );
    }
    format!("tenant-{}", owner.id.as_str())
}
fn app() -> Application {
    build(false)
}
fn build(proxy: bool) -> Application {
    let issuer = support::authority(&["a", "b"]);
    let pipeline = Pipeline::new(issuer.verifier(), vec![]).unwrap();
    let changed = Arc::new(AtomicBool::new(false));
    let gateway = Gateway::new(
        issuer,
        Catalog(changed.clone()),
        Membership(changed),
        config(),
        pipeline,
    )
    .unwrap()
    .on_failure(|e| match e {
        Failure::Rejected => StatusCode::FORBIDDEN,
        Failure::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
    });
    Application::configure()
        .replace_env(Env::default())
        .with_middleware(move |mw, _| {
            if proxy {
                mw.trust_proxies(["127.0.0.1"]);
            }
            mw.trust_hosts([
                "a.test",
                "b.test",
                "entry.test",
                "central.test",
                "*.school.test",
            ]);
            mw.prepend(Ingress(Arc::new(gateway)));
            mw.prepend(Duplicate);
        })
        .with_routing(|r, _| {
            r.routes(|router| {
                for path in [
                    config().named_pattern("central.orders").unwrap(),
                    config().named_pattern("tenant.orders").unwrap(),
                    "/schools/list",
                    "/both",
                    "/source",
                    "/account",
                    "/domain",
                    "/sub",
                    "/either",
                    "/keep/{school}",
                    "/central",
                    "/home",
                ] {
                    router.get(path, handler);
                }
            });
        })
        .create()
}

#[tokio::test]
async fn id_14_named_prefix_and_collisions() {
    let app = app();
    app.get("/orders")
        .header("host", "central.test")
        .header("x-fixture", "public")
        .await
        .assert_ok()
        .assert_see("public");
    app.get("/org/a/orders")
        .header("host", "entry.test")
        .header("x-fixture", "a")
        .await
        .assert_ok()
        .assert_see("tenant-a");
    app.get("/org/b/orders")
        .header("host", "entry.test")
        .header("x-fixture", "a")
        .await
        .assert_forbidden();
    for (path, name) in [
        ("/extra", "tenant.orders"),
        ("/org/{other}/orders", "other.orders"),
    ] {
        let mut c = config();
        c.routes
            .push(Route::new(path, Mode::Tenant, Host::Domain).named(name));
        assert!(c.validate().is_err());
    }
}

#[tokio::test]
async fn id_15_host_boundaries_and_agreement() {
    let app = app();
    for (path, host, member) in [
        ("/domain", "A.TEST", "a"),
        ("/sub", "b.school.test", "b"),
        ("/either", "a.school.test", "a"),
        ("/either", "b.test", "b"),
    ] {
        app.get(path)
            .header("host", host)
            .header("x-fixture", member)
            .await
            .assert_ok()
            .assert_see(&format!("tenant-{member}"));
    }
    for (path, host) in [
        ("/domain", "unknown.test"),
        ("/domain", "a.test."),
        ("/domain", "a..test"),
        ("/domain", "b.test"),
        ("/sub", "a.school.test.attacker.test"),
        ("/sub", "a.evilschool.test"),
        ("/sub", "x.a.school.test"),
        ("/sub", "school.test"),
        ("/sub", "central.test"),
        ("/either", "conflict.school.test"),
        ("/central", "a.test"),
        ("/domain", "central.test"),
        ("https://b.test/domain", "a.test"),
    ] {
        app.get(path)
            .header("host", host)
            .header("x-fixture", "a")
            .await
            .assert_status(403);
    }
    app.get("/domain")
        .header("host", "b.test")
        .header("x-forwarded-host", "a.test")
        .header("x-fixture", "a")
        .await
        .assert_status(403);
    let app = build(true);
    for key in ["forwarded", "x-forwarded-host", "x-original-url"] {
        app.get("/domain")
            .header("host", "a.test")
            .header("x-fixture", "a")
            .header(key, "a.test")
            .await
            .assert_status(403);
    }
}
#[tokio::test]
async fn id_15_path_projection_and_binding() {
    let app = app();
    for path in ["/schools/alpha/list?page=2", "/keep/a"] {
        app.get(path)
            .header("host", "entry.test")
            .header("x-fixture", "a")
            .await
            .assert_ok()
            .assert_see("tenant-a");
    }
    for path in [
        "/schools/list",
        "/schools//list",
        "/schools/../list",
        "/schools/alpha%2F../list",
        "/schools/%5c/list",
        "/schools/%252f/list",
        "/schools/leak/list",
        "/schools/shared/list",
        "/keep/b",
        "/keep/a/central",
    ] {
        app.get(path)
            .header("host", "entry.test")
            .header("x-fixture", "a")
            .await
            .assert_status(403);
    }
}
#[tokio::test]
async fn required_hints_cannot_override_each_other() {
    let app = app();
    let request = |path: &str| {
        app.get(path)
            .header("host", "a.test")
            .header("x-fixture", "a")
    };
    request("/both?school=a")
        .header("x-school", "a")
        .await
        .assert_ok();
    request("/both?school=a").await.assert_status(403);
    request("/both?school=a")
        .header("x-school", "a")
        .header("x-duplicate", "yes")
        .await
        .assert_status(403);
    for val in ["", "b", "a,a", "a b"] {
        request("/both?school=a")
            .header("x-school", val)
            .await
            .assert_status(403);
    }
    for path in [
        "/both",
        "/both?school=a&school=a",
        "/both?school=a&%73chool=b",
        "/both?school=b",
        "/both?school=a%00",
        "/both?school=",
    ] {
        request(path)
            .header("x-school", "a")
            .await
            .assert_status(403);
    }
}
#[tokio::test]
async fn origin_and_external_resolvers_have_no_authority() {
    let app = app();
    let request = |path: &str, member: &str| {
        app.get(path)
            .header("host", "entry.test")
            .header("x-fixture", member)
    };
    request("/source", "a")
        .header("origin", "https://a.test")
        .await
        .assert_ok();
    request("/source", "a").await.assert_status(403);
    for (origin, member) in [
        ("null", "a"),
        ("https://a.test.evil", "a"),
        ("https://a.test", "b"),
        ("https://b.test", "b"),
    ] {
        request("/source", member)
            .header("origin", origin)
            .await
            .assert_status(403);
    }
    for (account, status) in [
        ("acme", 200),
        ("many", 403),
        ("missing", 403),
        ("hang", 503),
    ] {
        request("/account", "a")
            .header("x-account", account)
            .await
            .assert_status(status)
            .assert_header("cache-control", "no-store");
    }
    request("/account", "a")
        .header("x-account", "acme")
        .header("x-reassign", "1")
        .await
        .assert_status(403);
}
#[tokio::test]
async fn id_15_universal_requires_explicit_policy_and_no_invalid_hint() {
    let app = app();
    for path in ["/home", "/central"] {
        app.get(path)
            .header("host", "central.test")
            .header("x-fixture", "public")
            .await
            .assert_ok()
            .assert_see("public");
    }
    app.get("/home")
        .header("host", "b.test")
        .header("x-fixture", "b")
        .await
        .assert_ok()
        .assert_see("tenant-b");
    app.get("/home")
        .header("host", "central.test")
        .await
        .assert_status(403);
    for (path, host) in [
        ("/home?school=a", "central.test"),
        ("/home", "unknown.test"),
        ("/domain", "central.test"),
        ("/central", "a.test"),
    ] {
        app.get(path)
            .header("host", host)
            .header("x-fixture", "public")
            .await
            .assert_status(403);
    }
    app.get("/home")
        .header("host", "central.test")
        .header("x-school", "bad")
        .header("x-fixture", "public")
        .await
        .assert_status(403);
}
#[test]
fn id_15_reject_untrusted_configuration_and_route_escape() {
    for column in ["private", "slug OR 1", "slug;"] {
        let mut c = config();
        c.routes[0].column = column;
        assert!(c.validate().is_err());
    }
    let mut c = config();
    c.routes[0].relations = &["private"];
    assert!(c.validate().is_err());
    let mut c = config();
    c.routes
        .push(Route::new("/schools/list", Mode::Central, Host::Entry));
    assert!(c.validate().is_err());
    let mut c = config();
    c.suffixes.push("x.school.test".into());
    assert!(c.validate().is_err());
}
