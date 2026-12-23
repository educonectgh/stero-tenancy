mod support;

use support::authority;

use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::config::Env;
use laravel::container::Inject;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::testing::MakesHttpRequests;
use rust_tenancy_lab::http::{ResolveTenant, TenantAuthorizer};
use rust_tenancy_lab::{ScopeError, TenantId, TenantRegistry, current_tenant, require_central};

type Trace = Arc<Mutex<Vec<&'static str>>>;

struct Registry(Trace);

impl TenantRegistry for Registry {
    type Error = &'static str;

    async fn find(&self, id: &TenantId) -> Result<Option<TenantId>, Self::Error> {
        require_central().unwrap();
        self.0.lock().unwrap().push("registry");
        let known = ["school-a", "school-b"]
            .iter()
            .any(|value| value.parse::<TenantId>().as_ref() == Ok(id));
        if known {
            Ok(Some(id.clone()))
        } else if "unavailable".parse::<TenantId>().as_ref() == Ok(id) {
            Err("synthetic registry outage")
        } else {
            Ok(None)
        }
    }
}

struct Policy(Trace);

impl TenantAuthorizer for Policy {
    async fn allows(&self, request: &Request, id: &TenantId) -> laravel::Result<bool> {
        require_central().unwrap();
        self.0.lock().unwrap().push("authorize");
        // Synthetic credentials and policy for this test application only.
        Ok(match request.header("x-fixture-credential") {
            Some("admin-fixture") => true,
            Some("member-a-fixture") => "school-a".parse::<TenantId>().as_ref() == Ok(id),
            _ => false,
        })
    }
}

struct Downstream(Trace);

struct TenantService(TenantId);

impl Middleware for Downstream {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let tenant = current_tenant().unwrap();
        assert_eq!(
            request.current_route().unwrap().param("tenant"),
            Some(tenant.as_str())
        );
        self.0.lock().unwrap().push("middleware before");
        let response = next.run(request).await;
        assert_eq!(current_tenant(), Ok(tenant));
        self.0.lock().unwrap().push("middleware after");
        Ok(response)
    }
}

fn application(trace: Trace) -> Application {
    let issuer = authority(&["school-a", "school-b", "unavailable"]);
    let service_trace = trace.clone();
    Application::configure()
        .replace_env(Env::default())
        .with_services(move |services| {
            services.bind(move |_| {
                let trace = service_trace.clone();
                async move {
                    let tenant = current_tenant().unwrap();
                    trace.lock().unwrap().push("handler dependency");
                    Ok(TenantService(tenant))
                }
            });
        })
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                router
                    .prefix("/schools")
                    .middleware(ResolveTenant::new(
                        issuer,
                        Registry(trace.clone()),
                        Policy(trace.clone()),
                    ))
                    .group(|router| {
                        let handler_trace = trace.clone();
                        router
                            .get(
                                "/{tenant}/records",
                                move |service: Inject<TenantService>, request: Request| {
                                    let trace = handler_trace.clone();
                                    async move {
                                        let tenant = current_tenant().unwrap();
                                        assert_eq!(service.0, tenant);
                                        assert_eq!(
                                            request.current_route().unwrap().param("tenant"),
                                            Some(tenant.as_str())
                                        );
                                        trace.lock().unwrap().push("handler");
                                        tenant.as_str().to_owned()
                                    }
                                },
                            )
                            .middleware(Downstream(trace));
                        router.get("/missing-parameter", || async {
                            "unexpected tenant handler"
                        });
                    });
                router.get("/public", || async {
                    assert_eq!(current_tenant(), Err(ScopeError::Missing));
                    "public"
                });
            });
        })
        .create()
}

#[tokio::test]
async fn authorization_and_resolution_run_before_tenant_middleware_and_handler() {
    let trace = Trace::default();
    let app = application(trace.clone());
    app.get("/schools/school-a/records")
        .header("x-fixture-credential", "member-a-fixture")
        .await
        .assert_ok()
        .assert_header("cache-control", "no-store")
        .assert_see("school-a");
    assert_eq!(
        *trace.lock().unwrap(),
        [
            "authorize",
            "registry",
            "middleware before",
            "handler dependency",
            "handler",
            "middleware after"
        ]
    );

    app.get("/public").await.assert_ok().assert_see("public");
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
}

#[tokio::test]
async fn an_unknown_tenant_never_reaches_the_tenant_route() {
    let trace = Trace::default();
    let app = application(trace.clone());
    let response = app
        .get("/schools/unknown/records")
        .header("x-fixture-credential", "admin-fixture")
        .await;
    response
        .assert_not_found()
        .assert_header("cache-control", "no-store");
    assert_eq!(*trace.lock().unwrap(), ["authorize", "registry"]);
}

#[tokio::test]
async fn unauthorized_callers_cannot_probe_the_registry_or_run_the_route() {
    let trace = Trace::default();
    let app = application(trace.clone());

    let anonymous = app.get("/schools/school-a/records").await;
    let other_tenant = app
        .get("/schools/school-b/records")
        .header("x-fixture-credential", "member-a-fixture")
        .await;
    assert_eq!(*trace.lock().unwrap(), ["authorize", "authorize"]);

    let unknown = app
        .get("/schools/unknown/records")
        .header("x-fixture-credential", "admin-fixture")
        .await;
    for denied in [anonymous, other_tenant] {
        denied
            .assert_not_found()
            .assert_header("cache-control", "no-store");
        assert_eq!(denied.text(), unknown.text());
    }
}

#[tokio::test]
async fn missing_or_invalid_route_identity_fails_before_authorization() {
    let trace = Trace::default();
    let app = application(trace.clone());
    for path in ["/schools/missing-parameter", "/schools/%20/records"] {
        app.get(path)
            .header("x-fixture-credential", "admin-fixture")
            .await
            .assert_not_found();
    }
    assert!(trace.lock().unwrap().is_empty());
}

#[tokio::test]
async fn registry_outage_fails_closed_with_service_unavailable() {
    let trace = Trace::default();
    let app = application(trace.clone());
    app.get("/schools/unavailable/records")
        .header("x-fixture-credential", "admin-fixture")
        .await
        .assert_status(503);
    assert_eq!(*trace.lock().unwrap(), ["authorize", "registry"]);
}

#[tokio::test]
async fn authorization_for_retired_incarnation_cannot_admit_recreated_tenant() {
    struct RotatingPolicy(rust_tenancy_lab::Authority);

    impl TenantAuthorizer for RotatingPolicy {
        async fn allows(&self, _: &Request, id: &TenantId) -> laravel::Result<bool> {
            require_central()?;
            self.0.retire(id)?;
            self.0.activate(id)?;
            Ok(true)
        }
    }

    let issuer = authority(&["school-a"]);
    let trace = Trace::default();
    let trace_for_app = trace.clone();
    let app = Application::configure()
        .replace_env(Env::default())
        .with_routing(move |routing, _| {
            routing.routes(move |router| {
                router
                    .prefix("/schools/{tenant}")
                    .middleware(ResolveTenant::new(
                        issuer.clone(),
                        Registry(trace_for_app),
                        RotatingPolicy(issuer),
                    ))
                    .group(|router| {
                        router.get("/records", || async { "unexpected tenant handler" });
                    });
            });
        })
        .create();

    app.get("/schools/school-a/records")
        .await
        .assert_not_found()
        .assert_header("cache-control", "no-store");
    assert_eq!(*trace.lock().unwrap(), ["registry"]);
}
