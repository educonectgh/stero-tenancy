//! Exercise the HTTP boundary without acting_as, session seeding or a caller-selected tenant.
use super::*;
use laravel::{
    auth::{Auth, Authenticate, PersonalAccessToken},
    axum::Router,
    config::Env,
    hash::Password,
    http::{Json, Middleware, Next, NoContent, Request, Response},
    testing::TestResponse,
};
use std::collections::HashMap;
use stero_tenancy::{
    TenantId,
    identification::{Config, Directory, Failure, Hint, Host, Mode, Observation, Policy, Route},
};
use tower::ServiceExt;

const NORTH: &str = "north.school.test";
const SOUTH: &str = "south.school.test";
const WEB: &str = "/students/1";
const API: &str = "/api/students/1";

laravel::auth::tokens_table!();

#[derive(serde::Deserialize, laravel::validation::Validate)]
struct Credentials {
    email: String,
    password: Password,
}

async fn login(auth: Auth<User>, Json(form): Json<Credentials>) -> Result<NoContent> {
    auth.attempt(&form.email, &form.password).await?;
    Ok(NoContent)
}

async fn logout(auth: Auth<User>) -> Result<NoContent> {
    auth.logout().await?;
    Ok(NoContent)
}

async fn revoke(auth: Auth<User>) -> Result<NoContent> {
    auth.token()
        .await?
        .expect("authenticated bearer token")
        .revoke()
        .await?;
    Ok(NoContent)
}

fn tenant_app() -> ApplicationBuilder {
    Application::configure()
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
            auth.tokens().prefix("school_");
        })
        .with_routing(|routing, _| {
            routing.web(|routes| {
                routes.post("/login", login);
                routes.post("/logout", logout).middleware(Authenticate);
                routes
                    .get("/students/{id}", show_student)
                    .middleware(Authenticate);
            });
            routing.api(|routes| {
                routes
                    .get("/students/{id}", show_student)
                    .middleware(Authenticate);
                routes.delete("/token", revoke).middleware(Authenticate);
            });
        })
}

// Static test directory. Stero validates the HTTP host, resolves it through
// this directory and rechecks admission before entering a tenant scope.
struct Schools;

impl Directory for Schools {
    type Permit = ();

    async fn find(&self, hint: &Hint, _: &[&str]) -> Result<Vec<Observation>, Failure> {
        require_central().unwrap();
        let Hint::Domain(host) = hint else {
            return Err(Failure::Rejected);
        };
        let school = match host.as_str() {
            NORTH => "north",
            SOUTH => "south",
            _ => return Ok(vec![]),
        };
        Ok(vec![Observation {
            id: school.parse().unwrap(),
            revision: 1,
            related: Default::default(),
        }])
    }

    async fn admit(&self, hints: &[Hint], owner: &Observation) -> Result<(), Failure> {
        let [hint] = hints else {
            return Err(Failure::Rejected);
        };
        if self.find(hint, &[]).await? != std::slice::from_ref(owner) {
            return Err(Failure::Rejected);
        }
        Ok(())
    }
}

// These fixture hosts expose login to guests. The selected application
// authenticates protected routes against its own users, sessions and tokens.
struct PublicLogin;
impl Policy for PublicLogin {
    async fn tenant(&self, _: &Request, id: &TenantId) -> Result<bool> {
        require_central()?;
        Ok(matches!(id.as_str(), "north" | "south"))
    }
}

struct Dispatch(HashMap<TenantId, Router>);
impl Middleware for Dispatch {
    async fn handle(&self, request: Request, _: Next) -> Result<Response> {
        let router = self.0.get(&current_tenant()?).ok_or(Failure::Rejected)?;
        let response = router.clone().oneshot(request.into_http()).await.unwrap();
        Ok(Response::from_http(response))
    }
}

struct School {
    host: &'static str,
    email: String,
    pupil: String,
    token: String,
}

async fn build() -> Result<(Application, School, School)> {
    use stero_tenancy::testing::RefreshTenancy;
    static HTTP: std::sync::LazyLock<RefreshTenancy> =
        std::sync::LazyLock::new(|| RefreshTenancy::new(tenant_app, central(), tenant()).unwrap());
    let world = HTTP.test().await?;
    let mut routers = HashMap::new();
    let mut seed_school = async |key: &str, host: &'static str| -> Result<School> {
        let school = world.create_tenant_as(key.parse()?).await?;
        let teacher = school.factory::<User>().create().await?;
        let pupil = school.factory::<Student>().create().await?;
        assert_eq!((teacher.id, pupil.id), (1, 1));
        let (router, token) = world
            .as_tenant(&school, async |app| {
                db::transaction(async |tx| migrate(tx).await).await?;
                let token = PersonalAccessToken::create(&*teacher, "teacher").await?;
                app.assert_database_has("personal_access_tokens", json!({"id": 1, "user_id": 1}))
                    .await;
                Ok((app.clone().into_router(), token.plain_text().to_owned()))
            })
            .await?;
        routers.insert(school.tenant_id().clone(), router);
        Ok(School {
            host,
            email: teacher.email.clone(),
            pupil: pupil.name.clone(),
            token,
        })
    };
    let north = seed_school("north", NORTH).await?;
    let south = seed_school("south", SOUTH).await?;
    // A placeholder in the gateway is a tenant hint. The student parameter
    // belongs only to the downstream Laravel route.
    let ingress = world.into_ingress(
        Schools,
        PublicLogin,
        Config {
            central: vec!["central.test".into()],
            routes: ["/login", "/logout", WEB, API, "/api/token"]
                .into_iter()
                .map(|path| Route::new(path, Mode::Tenant, Host::Domain))
                .collect(),
            ..Default::default()
        },
    )?;
    let edge = Application::configure()
        .replace_env(Env::default())
        .with_middleware(move |mw, _| {
            mw.trust_hosts(["*.school.test", "central.test"]);
            mw.prepend(Dispatch(routers));
            mw.prepend(ingress);
        })
        .try_create()?;
    Ok((edge, north, south))
}

async fn sign_in(edge: &Application, school: &School, password: &str) -> TestResponse {
    edge.post("/login")
        .header("host", school.host)
        .header("accept", "application/json")
        .json(json!({"email": school.email, "password": password}))
        .await
}

#[tokio::test]
async fn fresh_clients_cannot_replay_a_previous_tests_credentials() -> Result<()> {
    let (session, token) = {
        let (edge, north, _) = build().await?;
        let session = sign_in(&edge, &north, "fixture-password").await;
        session.assert_no_content();
        (session, north.token)
    };
    let (edge, north, _) = build().await?;
    edge.get(WEB)
        .header("host", NORTH)
        .header("accept", "application/json")
        .with_cookies_from(&session)
        .await
        .assert_unauthorized();
    edge.get(API)
        .header("host", NORTH)
        .token(token)
        .await
        .assert_unauthorized();
    edge.get(API)
        .header("host", NORTH)
        .token(&north.token)
        .await
        .assert_ok();
    Ok(())
}

#[tokio::test]
async fn sessions_are_bound_to_the_login_school() -> Result<()> {
    let (edge, north, south) = build().await?;
    let visit = async |host: &str, session: &TestResponse| {
        edge.get(WEB)
            .header("host", host)
            .header("accept", "application/json")
            .with_cookies_from(session)
            .await
    };
    let failed = sign_in(&edge, &north, "wrong").await;
    failed.assert_unprocessable();
    visit(NORTH, &failed).await.assert_unauthorized();
    let (a, b) = tokio::join!(
        sign_in(&edge, &north, "fixture-password"),
        sign_in(&edge, &south, "fixture-password"),
    );
    for (home, away, session) in [(&north, &south, &a), (&south, &north, &b)] {
        session.assert_no_content();
        visit(home.host, session)
            .await
            .assert_ok()
            .assert_see(&home.pupil)
            .assert_dont_see(&away.pupil);
        visit(away.host, session)
            .await
            .assert_unauthorized()
            .assert_dont_see(&home.pupil)
            .assert_dont_see(&away.pupil);
    }
    edge.post("/logout")
        .header("host", NORTH)
        .with_cookies_from(&a)
        .await
        .assert_no_content();
    visit(NORTH, &a).await.assert_unauthorized();
    visit(SOUTH, &b).await.assert_ok().assert_see(&south.pupil);
    Ok(())
}

#[tokio::test]
async fn bearer_tokens_are_validated_in_the_resolved_school() -> Result<()> {
    let (edge, north, south) = build().await?;
    let visit =
        async |host: &str, token: &str| edge.get(API).header("host", host).token(token).await;
    for (home, away) in [(&north, &south), (&south, &north)] {
        visit(home.host, &home.token)
            .await
            .assert_ok()
            .assert_see(&home.pupil)
            .assert_dont_see(&away.pupil);
        visit(away.host, &home.token)
            .await
            .assert_unauthorized()
            .assert_dont_see(&home.pupil)
            .assert_dont_see(&away.pupil);
        visit(home.host, "invalid").await.assert_unauthorized();
    }
    edge.delete("/api/token")
        .header("host", NORTH)
        .token(&north.token)
        .await
        .assert_no_content();
    visit(NORTH, &north.token).await.assert_unauthorized();
    visit(SOUTH, &south.token)
        .await
        .assert_ok()
        .assert_see(&south.pupil);
    Ok(())
}

#[tokio::test]
async fn hosts_resolve_before_authentication_and_reject_conflicting_hints() -> Result<()> {
    let (edge, north, south) = build().await?;
    let (a, b) = tokio::join!(
        edge.get(API)
            .header("host", "NORTH.school.test")
            .token(&north.token),
        edge.get(API).header("host", SOUTH).token(&south.token)
    );
    a.assert_ok()
        .assert_see(&north.pupil)
        .assert_dont_see(&south.pupil);
    b.assert_ok()
        .assert_see(&south.pupil)
        .assert_dont_see(&north.pupil);
    for host in ["unknown.school.test", "central.test"] {
        edge.get(API)
            .header("host", host)
            .token(&north.token)
            .await
            .assert_not_found();
    }
    edge.get(API)
        .header("host", NORTH)
        .header("x-tenant", "south")
        .token(&north.token)
        .await
        .assert_not_found();
    assert!(current_tenant().is_err());
    Ok(())
}
