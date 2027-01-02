//! Offline generation. Never copy application source, environment values or logs.
use crate::{
    Changes, LARAVEL_RUST_VERSION,
    options::{AGENTS, Choices, Plan, Skills, fail, has, token, valid_list},
    read,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io, path::Path};
use syn::{
    Expr, Item,
    visit::{self, Visit},
};

pub const CONFIG_PATH: &str = "src/config/tenancy.rs";
pub const PROVIDER_PATH: &str = "src/providers/tenant_service_provider.rs";
pub const LEGACY_SETUP_PATH: &str = "src/config/tenancy_setup.rs";
pub const GEN_PATH: &str = "src/generators/tenant_id_generator.rs";
const RECORD: &str = ".tenancy/installation.json";
pub const PENDING: &str = ".tenancy/installation.pending.json";
const REFERENCE: &str = "docs/tenancy/application.md";
const TASKS: &[(&str, &str, &str)] = &[
    (
        "core",
        "Review tenancy configuration and provider registration",
        "Read src/config/tenancy.rs, src/config/tenancy_setup.rs and src/providers/tenant_service_provider.rs. Register exactly one configured provider. Verify Cargo features and cargo run --locked -- list. Never initialize or repair a store at boot.",
    ),
    (
        "models",
        "Implement Tenant and Domain models or ID generators",
        "Check both model keys against TenantKeyKind. Generate candidates only inside authorized central creation. Reject mismatched namespaces. Test duplicates and existing identity lookups. Registry uniqueness remains mandatory.",
    ),
    (
        "database",
        "Implement tenant storage and provisioning",
        "Resolve the approved allocation on each execution. Reject central aliases. Verify restricted roles, distinct physical targets and isolation after pool reuse. For PostgreSQL schemas verify permissions and search paths. Never share tenant tables.",
    ),
    (
        "migrations",
        "Write Laravel Rust migrations",
        "Keep the three central migrations under database/migrations/ separate from the configured tenant directory (database/migrations/tenant/ by default). Verify registration and both histories. Preview tenant operations first. Prefer forward corrections. Never reset a store to hide a conflict.",
    ),
    (
        "identification",
        "Resolve tenant hosts and request hints",
        "Verify DNS ownership before binding the primary host and aliases. Use the primary host for outbound links. Reject reserved, conflicting, unknown or stale hints. Check independent live membership.",
    ),
    (
        "routing",
        "Implement tenant HTTP routes",
        "Declare the matching path in src/routes/tenant.rs and the identification plan. Pair strict routing with live membership. Test central, unauthorized and unknown hosts before exposing routes.",
    ),
    (
        "lifecycle",
        "Implement provisioning, retirement or recovery",
        "Check the application lifecycle hooks. Pass stable request IDs. Require migrations, seed history and verified resources before admission. Quarantine uncertain effects and reconcile pending receipts before retry. Retirement never authorizes permanent deletion.",
    ),
    (
        "resources",
        "Work with cache, filesystem or sessions",
        "Use only bound resources in admitted scope. Validate session membership and CSRF. Use a dedicated private disk root. Test identical keys and filenames across tenants and stale sessions after rotation. Never fall back to central helpers.",
    ),
    (
        "queues",
        "Dispatch jobs and implement tenant workers",
        "Register the same operation names on producer and worker. Dispatch stable IDs in authorized scope. Re-admit and reload on each attempt. Test stale revisions, cancellation, retries and duplicate delivery. Keep central jobs separate.",
    ),
    (
        "security",
        "Review authorization and tenant boundaries",
        "Protect the restricted writer and enrollment evidence. Never edit tenancy_meta, replace markers, publish credentials, grant operator rights automatically or infer access from an identifier. Test denied cross-tenant access after rotation.",
    ),
    (
        "testing",
        "Verify tenancy changes locally",
        "Use synthetic tenants with overlapping row IDs. Test allow, denial, worker reuse and cancellation. Verify separate migration histories. Report skipped engines. Never use production data.",
    ),
    (
        "troubleshooting",
        "Diagnose boot, permissions or migration failures",
        "Check provider registration, feature flags, operator UID, target privileges and migration status. Preserve both registry and protection journal. Stop on uncertain effects. Redact sensitive values and request authorized offline review.",
    ),
    (
        "feedback",
        "Handle missing tenancy features, unsupported requests and possible package defects",
        "Verify the installed version, current public API, documentation and configuration. Distinguish an application binding problem from a package defect or missing feature. Never invent behavior. Explain the gap and search matching open and closed issues using sanitized terms. Link duplicates. Otherwise offer a draft or a supported alternative. Include versions, classification, expected and actual behavior, minimal synthetic reproduction and acceptance criteria. Exclude private code, domains, credentials, logs and customer data. Show the exact repository, title and body. Ask for explicit developer confirmation before posting or commenting. Installation never grants permission. If access or repository identity is uncertain, leave a copyable draft only.",
    ),
];
fn digest(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
#[derive(Default)]
struct Extensions(Vec<String>);
impl<'ast> Visit<'ast> for Extensions {
    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if node.method == "extension"
            && let Some(Expr::Lit(v)) = node.args.iter().nth(1)
            && let syn::Lit::Str(l) = &v.lit
            && token(&l.value())
        {
            let facility = match node.args.first() {
                Some(Expr::Path(p)) => p.path.segments.last().map(|s| s.ident.to_string()),
                _ => None,
            };
            self.0.push(
                format!("{}-{}", facility.unwrap_or("extension".into()), l.value())
                    .to_ascii_lowercase(),
            );
        }
        visit::visit_expr_method_call(self, node)
    }
}

type Index = BTreeMap<String, String>;

// Only infer conventional module files containing the requested function.
// Re-exports, path attributes and ambiguous layouts require a host-owned mapping.
fn factory_source(root: &Path, factory: &str) -> io::Result<String> {
    let (module, function) = factory
        .rsplit_once("::")
        .ok_or_else(|| fail("Invalid factory"))?;
    let candidates = if module == "crate" {
        ["src/lib.rs".into(), "src/main.rs".into()]
    } else {
        let path = module.replace("::", "/").replacen("crate/", "src/", 1);
        [format!("{path}.rs"), format!("{path}/mod.rs")]
    };
    let mut found = None;
    for path in candidates {
        if let Some(body) = read(root, &path)?
            && let Ok(file) = syn::parse_file(&body)
            && file
                .items
                .iter()
                .any(|i| matches!(i, Item::Fn(f) if f.sig.ident == function))
        {
            if found.is_some() {
                return Err(fail(
                    "Ambiguous factory. Supply --extension id-factory=src/file.rs",
                ));
            }
            found = Some(path);
        }
    }
    found.ok_or_else(|| {
        fail("Supply the factory implementation with --extension id-factory=src/file.rs")
    })
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    version: u32,
    pub plan: Plan,
    extensions: Index,
    inputs: Index,
    outputs: Index,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Install,
    Generate,
    Update,
}

impl Record {
    pub fn new(plan: Plan) -> Self {
        Self {
            version: 1,
            plan,
            extensions: Index::new(),
            inputs: Index::new(),
            outputs: Index::new(),
        }
    }
    pub fn load(root: &Path) -> io::Result<Option<Self>> {
        read(root, RECORD)?.as_deref().map(Self::decode).transpose()
    }
    pub fn decode(raw: &str) -> io::Result<Self> {
        let record: Self =
            serde_json::from_str(raw).map_err(|_| fail("Invalid installation record"))?;
        if record.version != 1 {
            return Err(fail("Unsupported installation record version"));
        }
        record.plan.validate()?;
        Ok(record)
    }
    pub fn tracks_legacy_setup(&self) -> bool {
        self.inputs.contains_key(LEGACY_SETUP_PATH)
    }

    pub fn check_retry(&self, choices: &Choices, extensions: &[String]) -> io::Result<()> {
        let plan = serde_json::to_value(&self.plan)?;
        let mut choices = choices.clone();
        if let Some(header) = &mut choices.header {
            header.make_ascii_lowercase();
        }
        let args = serde_json::to_value(choices)?;
        let same = args
            .as_object()
            .is_some_and(|fields| fields.iter().all(|(k, v)| v.is_null() || plan[k] == *v));
        if !same
            || !extensions.iter().all(|e| {
                e.split_once('=').is_some_and(|(k, v)| {
                    self.extensions
                        .get(&k.to_lowercase())
                        .is_some_and(|p| p == v)
                })
            })
        {
            return Err(fail(
                "Existing settings differ. Edit the application explicitly or update extension skills.",
            ));
        }
        Ok(())
    }
    pub fn save(&self, root: &Path, changes: &mut Changes) -> io::Result<()> {
        changes.put(RECORD, read(root, RECORD)?, self.encode()?);
        Ok(())
    }
    pub fn encode(&self) -> io::Result<String> {
        Ok(serde_json::to_string_pretty(self)? + "\n")
    }
    pub fn generate(
        &mut self,
        root: &Path,
        changes: &mut Changes,
        extras: &[String],
        mode: Mode,
    ) -> io::Result<()> {
        for pair in extras {
            let (k, v) = pair
                .split_once('=')
                .ok_or_else(|| fail("Use --extension name=src/file.rs"))?;
            self.extensions.insert(k.to_ascii_lowercase(), v.into());
        }
        let p = &self.plan;
        let mut extensions = self.extensions.clone();
        if p.example() {
            extensions.insert("id-generator".into(), GEN_PATH.into());
        }
        if !p.factory.is_empty() && p.agents != "none" && !extensions.contains_key("id-factory") {
            extensions.insert("id-factory".into(), factory_source(root, &p.factory)?);
        }
        let mut inputs = Index::new();
        let mut source = |path: &str| -> io::Result<syn::File> {
            let s = if let Some((_, _, v)) = changes.0.iter().find(|v| v.0 == path) {
                v.clone()
            } else {
                read(root, path)?.ok_or_else(|| fail(&format!("Missing source {path}")))?
            };
            inputs.insert(path.into(), digest(&s));
            syn::parse_file(&s).map_err(|_| fail("Cannot inspect Rust source"))
        };
        let legacy = crate::source::uses_legacy_setup(&source(CONFIG_PATH)?);
        let mut paths = vec![PROVIDER_PATH, CONFIG_PATH];
        if legacy {
            paths.push(LEGACY_SETUP_PATH);
        }
        for path in paths {
            let mut visitor = Extensions::default();
            visitor.visit_file(&source(path)?);
            for name in visitor.0 {
                extensions.entry(name).or_insert_with(|| path.into());
            }
        }
        let mut tasks = BTreeMap::<String, (String, String)>::new();
        for (name, path) in extensions {
            let key = format!("custom-{}", name.replace('_', "-"));
            if !token(&name)
                || key.len() > 56
                || key.contains("--")
                || key.ends_with('-')
                || !path.starts_with("src/")
                || !path.ends_with(".rs")
                || !path.split('/').all(|s| token(s.trim_end_matches(".rs")))
            {
                return Err(fail(
                    "Expected a short skill name and a relative Rust path under src/",
                ));
            }
            let mut api = vec![];
            for item in source(&path)?.items {
                let id = match item {
                    Item::Fn(f) if matches!(f.vis, syn::Visibility::Public(_)) => Some(f.sig.ident),
                    Item::Struct(f) if matches!(f.vis, syn::Visibility::Public(_)) => Some(f.ident),
                    Item::Impl(i) => i
                        .trait_
                        .and_then(|(_, p, _)| p.segments.last().map(|s| s.ident.clone())),
                    _ => None,
                };
                if let Some(id) = id
                    && token(&id.to_string())
                {
                    api.push(id.to_string())
                }
            }
            let description = format!("Work on the {name} extension");
            let body = format!(
                "Inspect {path}. Public symbols and implemented traits include {}. Verify registration in {PROVIDER_PATH} and {CONFIG_PATH}. Read the actual implementation before calling it. Test with two authorized tenants and one denied scope. Preserve its custom API and never persist secrets.",
                if api.is_empty() {
                    "no statically detected names".into()
                } else {
                    api.join(", ")
                }
            );
            if tasks.insert(key, (description, body)).is_some() {
                return Err(fail("Conflicting extension names"));
            }
        }
        self.inputs = inputs;
        for &(name, description, body) in TASKS {
            if p.agents == "none"
                || name == "queues" && !has(&p.services, "queue")
                || name == "resources"
                    && !["cache", "sessions", "filesystem", "redis"]
                        .iter()
                        .any(|s| has(&p.services, s))
                || matches!(name, "identification" | "routing") && p.identification == "later"
            {
                continue;
            }
            let body = if name == "core" && !legacy {
                body.replace(
                    "src/config/tenancy.rs, src/config/tenancy_setup.rs and",
                    "src/config/tenancy.rs and",
                )
            } else {
                body.into()
            };
            tasks.insert(name.into(), (description.into(), body));
        }
        let summary = format!(
            "Installed with {} / {}, {} IDs ({} keys) and {} identification. Selected services include {}. Provisioning uses {}. Deletion uses {}. Current Rust configuration takes precedence.",
            p.driver,
            p.isolation,
            p.id,
            p.key,
            p.identification,
            p.services,
            p.provisioning,
            p.deletion
        );
        let (template, sources) = if legacy {
            (
                1,
                format!("{CONFIG_PATH}, {PROVIDER_PATH} and {LEGACY_SETUP_PATH}"),
            )
        } else {
            (2, format!("{CONFIG_PATH} and {PROVIDER_PATH}"))
        };
        let mut reference = format!(
            "# Application tenancy\n\nLaravel Rust {LARAVEL_RUST_VERSION} · installer {} · template {template}\n\n{summary}\n\nUse the application's pinned Laravel Rust APIs, conventions and extension points wherever they meet the requirement. Add a custom implementation only for a verified capability gap or a concrete requirement Laravel cannot meet.\n\nVerify {sources} before changing behavior. Phase 7 allows fresh protected V5 enrollment on one trusted Linux host. Keep the three central migrations separate from tenant migrations. Never edit tenancy_meta.\n\n",
            env!("CARGO_PKG_VERSION")
        );
        if !p.factory.is_empty() {
            reference.push_str(&format!("The ID factory is {}().\n\n", p.factory));
        }
        reference.push_str(crate::guide::APPLICATION);
        reference.push_str("\n\n## Local skills\n\n");
        let mut outputs = Index::new();
        for (name, (description, body)) in tasks {
            let id = format!("tenancy-{name}");
            reference.push_str(&format!("- {id} — {description}\n"));
            let help = if name == "feedback" {
                "Ask the developer to provide the upstream issue tracker. If none is available, return the sanitized draft for the developer to share. After confirming the tracker and showing the draft, wait for explicit developer approval before posting. If approved, submit only the reviewed draft and return the issue link."
            } else {
                "If requested behavior is missing, consult tenancy-feedback. Never post without explicit approval."
            };
            let skill = format!(
                "---\nname: {id}\ndescription: {description}\n---\n\n# {description}\n\nRead {REFERENCE} and check {CONFIG_PATH} first.\n\n{summary}\n\n{body}\n\n{help}\n"
            );
            for (dir, active) in [
                (
                    ".agents",
                    p.agents != "none" && p.agents.split(',').any(|s| s != "claude"),
                ),
                (".claude", has(&p.agents, "claude")),
            ] {
                if active {
                    outputs.insert(format!("{dir}/skills/{id}/SKILL.md"), skill.clone());
                }
            }
        }
        outputs.insert(REFERENCE.into(), reference);
        for (path, body) in outputs {
            let current = read(root, &path)?;
            if mode == Mode::Install && current.is_some() {
                println!("  Preserve   {path}");
                // Never adopt a customized file as installer-owned.
                if current.as_ref() == Some(&body) {
                    self.outputs.insert(path, digest(&body));
                }
                continue;
            }
            if let Some(old) = &current
                && old != &body
            {
                if self.outputs.get(&path) != Some(&digest(old)) {
                    return Err(fail(&format!("Edited or unowned file preserved: {path}")));
                }
                if mode == Mode::Generate && path != REFERENCE {
                    return Err(fail(
                        "Preview tenancy:skills --update --dry-run before updating",
                    ));
                }
            }
            self.outputs.insert(path.clone(), digest(&body));
            changes.put(&path, current, body);
        }
        Ok(())
    }
}
pub fn command(args: Skills) -> io::Result<()> {
    let root = args.root.canonicalize()?;
    let saved = Record::load(&root)?;
    if args.list {
        for (name, _, _) in TASKS {
            println!("available tenancy-{name}")
        }
        if let Some(r) = saved {
            for k in r.outputs.keys() {
                println!("tracked {k}")
            }
        }
        return Ok(());
    }
    let mut r = saved.ok_or_else(|| fail("No guided installation record found"))?;
    if let Some(a) = args.agents {
        if !valid_list(&a, AGENTS) || a == "none" {
            return Err(fail("Invalid assistant selection"));
        }
        r.plan.agents = a;
    } else if r.plan.agents == "none" && !args.check {
        r.plan.agents = "other".into();
    }
    let mut files = Changes::default();
    r.generate(
        &root,
        &mut files,
        &args.extension,
        if args.update || args.dry_run || args.check {
            Mode::Update
        } else {
            Mode::Generate
        },
    )?;
    r.save(&root, &mut files)?;
    files.show();
    if args.check && !files.0.is_empty() {
        return Err(fail(
            "Tenancy sources or skills changed. Review the settings before updating.",
        ));
    }
    if !args.check && !args.dry_run {
        files.apply(&root)?
    }
    Ok(())
}
