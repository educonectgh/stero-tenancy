//! Inspect real Rust expressions and splice only the new builder calls.
//! Reprinting a syntax tree would discard comments and reformat user code.
use std::path::Path;
use syn::{
    Expr, FnArg, Item, Lit, Meta, Pat, ReturnType, Stmt, Type, UseTree,
    spanned::Spanned,
    visit::{self, Visit},
};

const PROVIDER: &str = "
        .with_providers(|providers| {
            providers.add(tenancy_provider::TenantServiceProvider);
        })";
const LOCAL_PROVIDER: &str = "tenancy_provider::TenantServiceProvider";
const PROVIDER_MODULE: &str = "
#[path = \"providers/tenant_service_provider.rs\"]
pub(crate) mod tenancy_provider;
";
const CONFIG: &str = "
        .with_config(tenancy_config::configure)";
const MODULE: &str = "
#[path = \"config/tenancy.rs\"]
pub(crate) mod tenancy_config;
";

/// The published models and routes are sibling modules of the managed config
/// in either supported entry point. Never replace an existing declaration.
pub fn register_published_modules(source: &str, models: bool) -> Result<String, &'static str> {
    let file = syn::parse_file(source).map_err(|_| "cannot parse application source")?;
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut updated = source.to_owned();
    for (name, path) in [
        ("tenancy_tenant_model", "models/tenant.rs"),
        ("tenancy_domain_model", "models/domain.rs"),
        ("tenant_routes", "routes/tenant.rs"),
    ] {
        if !models && name != "tenant_routes" {
            continue;
        }
        let modules = file
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Mod(module) if module.ident == name => Some(module),
                _ => None,
            })
            .collect::<Vec<_>>();
        match modules.as_slice() {
            [] => {
                if !updated.ends_with('\n') {
                    updated.push_str(newline);
                }
                updated.push_str(&format!(
                    "#[path = \"{path}\"]{newline}pub mod {name};{newline}"
                ));
            }
            [module]
                if module.content.is_none()
                    && module.attrs.len() == 1
                    && module.attrs[0].path().is_ident("path")
                    && matches!(&module.attrs[0].meta, Meta::NameValue(value)
                    if matches!(&value.value, Expr::Lit(lit)
                        if matches!(&lit.lit, Lit::Str(value) if value.value() == path))) => {}
            _ => return Err("ambiguous existing tenant model or route module, left unchanged"),
        }
    }
    syn::parse_file(&updated).map_err(|_| "cannot register published modules")?;
    Ok(updated)
}

pub fn check_published(source: &str, symbol: &str, model: bool) -> Result<(), &'static str> {
    let file = syn::parse_file(source).map_err(|_| "cannot parse existing published file")?;
    let matching = file.items.iter().filter(|item| {
        if model {
            matches!(item, Item::Struct(item) if item.ident == symbol && matches!(item.vis, syn::Visibility::Public(_)))
        } else {
            matches!(item, Item::Fn(item) if item.sig.ident == symbol && matches!(item.vis, syn::Visibility::Public(_)))
        }
    }).count();
    if matching != 1 {
        return Err(
            "existing file does not expose the expected symbol; preserve and adopt manually",
        );
    }
    Ok(())
}

pub fn matches_key(source: &str, symbol: &str, key: &str) -> bool {
    let Ok(file) = syn::parse_file(source) else {
        return false;
    };
    let expected = if symbol == "Tenant" {
        "TenantModel"
    } else {
        "TenantDomain"
    };
    let mut keys = file.items.iter().filter_map(|item| {
        let Item::Impl(i) = item else { return None };
        let Type::Path(target) = i.self_ty.as_ref() else {
            return None;
        };
        if !target.path.is_ident(symbol) || i.trait_.as_ref()?.1.segments.last()?.ident != expected
        {
            return None;
        }
        i.items.iter().find_map(|item| match item {
            syn::ImplItem::Type(t) if t.ident == "Key" => Some(&t.ty),
            _ => None,
        })
    });
    matches!(keys.next(),Some(Type::Path(ty)) if ty.path.is_ident(key)) && keys.next().is_none()
}

pub fn check_config(source: &str) -> Result<(), &'static str> {
    let file =
        syn::parse_file(source).map_err(|_| "cannot parse existing config, left unchanged")?;
    let mut functions = file.items.iter().filter_map(|item| match item {
        Item::Fn(f) if f.sig.ident == "configure" => Some(f),
        _ => None,
    });
    let invalid = "expected pub fn configure(&mut Config, &Env), left unchanged";
    let f = functions.next().ok_or(invalid)?;
    let sig = &f.sig;
    let visible = match &f.vis {
        syn::Visibility::Public(_) => true,
        syn::Visibility::Restricted(vis) => {
            vis.path.is_ident("crate") || vis.path.is_ident("super")
        }
        syn::Visibility::Inherited => false,
    };
    let returns_unit = match &sig.output {
        ReturnType::Default => true,
        ReturnType::Type(_, ty) => {
            matches!(ty.as_ref(), Type::Tuple(tuple) if tuple.elems.is_empty())
        }
    };
    if functions.next().is_some()
        || !visible
        || sig.asyncness.is_some()
        || sig.unsafety.is_some()
        || sig.abi.is_some()
        || sig.variadic.is_some()
        || !sig.generics.params.is_empty()
        || f.attrs
            .iter()
            .any(|attr| attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr"))
        || !returns_unit
    {
        return Err(invalid);
    }
    let args = sig.inputs.iter().collect::<Vec<_>>();
    if let [config, env] = args.as_slice()
        && config_arg(config, "Config", true, &file.items)
        && config_arg(env, "Env", false, &file.items)
    {
        return Ok(());
    }
    Err(invalid)
}

/// The original installer published an external setup module beside the config.
/// Keep such applications intact; never infer ownership from a filename alone.
pub fn uses_legacy_setup(file: &syn::File) -> bool {
    file.items.iter().any(|item| {
        matches!(item, Item::Mod(module) if module.content.is_none()
        && module.attrs.iter().any(|attr| attr.path().is_ident("path")
            && matches!(&attr.meta, Meta::NameValue(value)
                if matches!(&value.value, Expr::Lit(lit)
                    if matches!(&lit.lit, Lit::Str(path) if {
                        let value = path.value();
                        let path = Path::new(&value);
                        path.strip_prefix(".").unwrap_or(path) == Path::new("tenancy_setup.rs")
                    })))))
    })
}

fn config_arg(arg: &FnArg, name: &str, mutable: bool, items: &[Item]) -> bool {
    let FnArg::Typed(arg) = arg else { return false };
    let Type::Reference(reference) = arg.ty.as_ref() else {
        return false;
    };
    let Type::Path(ty) = reference.elem.as_ref() else {
        return false;
    };
    if reference.mutability.is_some() != mutable
        || reference.lifetime.is_some()
        || ty.qself.is_some()
        || ty
            .path
            .segments
            .iter()
            .any(|segment| !segment.arguments.is_none())
    {
        return false;
    }
    let expected = ["laravel", "config", name];
    if ty
        .path
        .segments
        .iter()
        .map(|segment| &segment.ident)
        .eq(expected)
    {
        return true;
    }
    ty.path.get_ident().is_some_and(|ident| {
        items.iter().any(|item| {
            matches!(item, Item::Use(import)
            if import.attrs.is_empty() && imports_type(&import.tree, &expected, ident))
        })
    })
}

fn imports_type(tree: &UseTree, path: &[&str], local: &syn::Ident) -> bool {
    match (tree, path) {
        (UseTree::Path(prefix), [first, remaining @ ..]) if prefix.ident == *first => {
            imports_type(&prefix.tree, remaining, local)
        }
        (UseTree::Group(group), _) => group
            .items
            .iter()
            .any(|tree| imports_type(tree, path, local)),
        (UseTree::Name(name), [last]) => name.ident == *last && name.ident == *local,
        (UseTree::Rename(rename), [last]) => rename.ident == *last && rename.rename == *local,
        _ => false,
    }
}

#[derive(Default)]
struct Registrations {
    providers: usize,
    local: usize,
    configs: usize,
}

#[derive(Default)]
struct ProviderReferences(usize);
impl<'ast> Visit<'ast> for ProviderReferences {
    fn visit_ident(&mut self, name: &'ast syn::Ident) {
        if *name == "TenancyConsoleProvider" || *name == "TenantServiceProvider" {
            self.0 += 1;
        }
    }
}

impl<'ast> Visit<'ast> for Registrations {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "add"
            && let Some(mut provider) = call.args.first()
        {
            if let Expr::Path(name) = provider
                && name
                    .path
                    .segments
                    .iter()
                    .any(|s| s.ident == "TenantServiceProvider")
            {
                self.providers += 1;
                self.local += usize::from(path_is(
                    &name.path,
                    &["tenancy_provider", "TenantServiceProvider"],
                ));
            }
            // A host may have added .with_schema(...) after installation.
            while let Expr::MethodCall(builder) = provider {
                provider = &builder.receiver;
            }
            if let Expr::Call(init) = provider
                && let Expr::Path(name) = &*init.func
                && name
                    .path
                    .segments
                    .iter()
                    .any(|s| s.ident == "TenancyConsoleProvider")
            {
                self.providers += 1;
            }
        }
        visit::visit_expr_method_call(self, call);
    }
}

fn path_is(path: &syn::Path, names: &[&str]) -> bool {
    path.leading_colon.is_none()
        && path.segments.len() == names.len()
        && path
            .segments
            .iter()
            .zip(names)
            .all(|(segment, name)| segment.ident == *name && segment.arguments.is_none())
}

/// Match only the old installer's exact (possibly rustfmt-formatted) callback.
/// Do not replace hand-written providers with schema or custom extensions.
fn legacy_argument(method: &syn::ExprMethodCall) -> Option<proc_macro2::Span> {
    let [Expr::Closure(closure)] = method.args.iter().collect::<Vec<_>>().as_slice() else {
        return None;
    };
    let [Pat::Ident(binding)] = closure.inputs.iter().collect::<Vec<_>>().as_slice() else {
        return None;
    };
    if binding.ident != "providers"
        || binding.mutability.is_some()
        || binding.by_ref.is_some()
        || binding.subpat.is_some()
        || closure.capture.is_some()
        || closure.asyncness.is_some()
    {
        return None;
    }
    let Expr::Block(block) = closure.body.as_ref() else {
        return None;
    };
    let [Stmt::Expr(Expr::MethodCall(add), Some(_))] = block.block.stmts.as_slice() else {
        return None;
    };
    if add.method != "add"
        || !matches!(add.receiver.as_ref(), Expr::Path(path) if path_is(&path.path, &["providers"]))
    {
        return None;
    }
    let [Expr::Call(call)] = add.args.iter().collect::<Vec<_>>().as_slice() else {
        return None;
    };
    if call.args.is_empty()
        && matches!(call.func.as_ref(), Expr::Path(path)
        if path_is(&path.path, &["stero_tenancy", "provider", "TenancyConsoleProvider", "default"]))
    {
        Some(call.span())
    } else {
        None
    }
}

pub fn check_provider(source: &str) -> Result<(), &'static str> {
    let file =
        syn::parse_file(source).map_err(|_| "cannot parse existing provider, left unchanged")?;
    let structs = file.items.iter().filter(|item| matches!(item,
        Item::Struct(s) if s.ident == "TenantServiceProvider"
            && matches!(s.vis, syn::Visibility::Public(_))
            && matches!(s.fields, syn::Fields::Unit)
            && s.generics.params.is_empty()
            && !s.attrs.iter().any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
    )).count();
    let implementations = file.items.iter().filter(|item| matches!(item,
        Item::Impl(i) if i.trait_.as_ref().is_some_and(|(_, p, _)| p.segments.last().is_some_and(|s| s.ident == "ServiceProvider"))
            && matches!(i.self_ty.as_ref(), Type::Path(p) if path_is(&p.path, &["TenantServiceProvider"]))
    )).count();
    if structs == 1 && implementations == 1 {
        Ok(())
    } else {
        Err(
            "expected a public unit TenantServiceProvider implementing ServiceProvider, left unchanged",
        )
    }
}

fn provider_module(items: &[Item]) -> Result<bool, &'static str> {
    let mut modules = items.iter().filter_map(|item| match item {
        Item::Mod(m) if m.ident == "tenancy_provider" => Some(m),
        _ => None,
    });
    let Some(m) = modules.next() else {
        return Ok(false);
    };
    let invalid = "cannot identify the existing tenancy_provider module, left unchanged";
    if modules.next().is_some()
        || m.content.is_some()
        || m.attrs
            .iter()
            .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
    {
        return Err(invalid);
    }
    let mut paths = m.attrs.iter().filter(|a| a.path().is_ident("path"));
    if let Some(attr) = paths.next()
        && paths.next().is_none()
        && let Meta::NameValue(value) = &attr.meta
        && let Expr::Lit(value) = &value.value
        && let Lit::Str(value) = &value.lit
        && value.value() == "providers/tenant_service_provider.rs"
    {
        return Ok(true);
    }
    Err(invalid)
}

pub fn register(source: &str, function: &str) -> Result<String, &'static str> {
    let file = syn::parse_file(source).map_err(|_| "cannot parse Rust source")?;
    let mut references = ProviderReferences::default();
    references.visit_file(&file);
    let mut functions = file.items.iter().filter_map(|item| match item {
        Item::Fn(f) if f.sig.ident == function => Some(f),
        _ => None,
    });
    let Some(f) = functions.next() else {
        return Err("missing application builder function");
    };
    if functions.next().is_some() {
        return Err("ambiguous application builder");
    }
    let Some(Stmt::Expr(tail, None)) = f.block.stmts.last() else {
        return Err("expected a returned Application::configure() chain");
    };
    let mut expr = tail;
    let mut found = Registrations::default();
    let mut legacy = None;
    while let Expr::MethodCall(method) = expr {
        if method.method == "with_providers" {
            if let Some(span) = legacy_argument(method) {
                legacy = Some(span);
            }
            for arg in &method.args {
                found.visit_expr(arg);
            }
        }
        if method.method == "with_config"
            && let Some(Expr::Path(name)) = method.args.first()
        {
            found.configs += usize::from(loads_managed_config(&file.items, &name.path)?);
        }
        expr = &method.receiver;
    }
    let Expr::Call(builder) = expr else {
        return Err("expected Application::configure()");
    };
    if !matches!(&*builder.func, Expr::Path(p)
        if p.path.segments.iter().rev().take(2).map(|s| &s.ident).eq(["configure", "Application"]))
        || !builder.args.is_empty()
    {
        return Err("expected Application::configure()");
    }

    if found.providers > 1 || found.configs > 1 {
        return Err("duplicate tenancy registrations, left unchanged");
    }
    // A managed registration has exactly one provider identifier. Any other
    // reference may register through an alias, a binding, or a helper.
    if references.0 != found.local + usize::from(legacy.is_some()) {
        return Err("cannot identify ownership of existing provider registration, left unchanged");
    }
    let module = provider_module(&file.items)?;
    if module != (found.local == 1) {
        return Err("tenancy_provider module and registration disagree, left unchanged");
    }
    if found.providers == 1 && found.local == 0 && legacy.is_none() {
        return Err("cannot identify ownership of existing provider registration, left unchanged");
    }
    let mut updated = source.to_owned();
    let mut calls = String::new();
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    if found.providers == 0 {
        calls.push_str(PROVIDER);
    }
    if !module {
        if !updated.ends_with('\n') {
            updated.push_str(newline);
        }
        updated.push_str(&PROVIDER_MODULE.replace('\n', newline));
    }
    if found.configs == 0 {
        if file
            .items
            .iter()
            .any(|i| matches!(i, Item::Mod(m) if m.ident == "tenancy_config"))
        {
            return Err("module tenancy_config already exists without matching with_config");
        }
        calls.push_str(CONFIG);
        if !source.ends_with('\n') {
            updated.push_str(newline);
        }
        updated.push_str(&MODULE.replace('\n', newline));
    }
    // parse_file strips a leading UTF-8 BOM and Unix shebang before lexing.
    let offset = source.len() - source.trim_start_matches('\u{feff}').len()
        + file.shebang.as_ref().map_or(0, String::len);
    let end = offset + builder.paren_token.span.close().byte_range().end;
    if !source
        .get(..end)
        .is_some_and(|prefix| prefix.ends_with(')'))
    {
        return Err("could not locate application builder");
    }
    if let Some(span) = legacy {
        let range = span.byte_range();
        let range = (offset + range.start)..(offset + range.end);
        if source.get(range.clone()).is_none() || range.start < end {
            return Err("could not locate legacy provider registration");
        }
        updated.replace_range(range, LOCAL_PROVIDER);
    }
    updated.insert_str(end, &calls.replace('\n', newline));
    syn::parse_file(&updated).map_err(|_| "could not insert provider safely")?;
    Ok(updated)
}

fn loads_managed_config(items: &[Item], path: &syn::Path) -> Result<bool, &'static str> {
    let segments = path
        .segments
        .iter()
        .map(|segment| &segment.ident)
        .collect::<Vec<_>>();
    let [prefix @ .., module, function] = segments.as_slice() else {
        return Ok(false);
    };
    if *function != "configure" || (*module != "tenancy" && *module != "tenancy_config") {
        return Ok(false);
    }
    let ambiguous = "cannot identify the file loaded by the existing tenancy config callback";
    if path.leading_colon.is_some()
        || !(prefix.is_empty() || matches!(prefix, [part] if **part == "self"))
    {
        return Err(ambiguous);
    }
    let module = items
        .iter()
        .find_map(|item| match item {
            Item::Mod(m) if m.ident == **module => Some(m),
            _ => None,
        })
        .ok_or(ambiguous)?;
    if module.content.is_some() {
        return Ok(false);
    }
    let mut attrs = module
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("path"));
    let Some(attr) = attrs.next() else {
        return Err(ambiguous);
    };
    if attrs.next().is_some()
        || module
            .attrs
            .iter()
            .any(|attr| attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr"))
    {
        return Err(ambiguous);
    }
    let Meta::NameValue(path) = &attr.meta else {
        return Err(ambiguous);
    };
    let Expr::Lit(path) = &path.value else {
        return Err(ambiguous);
    };
    let Lit::Str(path) = &path.lit else {
        return Err(ambiguous);
    };
    Ok(std::path::Path::new(&path.value()) == std::path::Path::new("config/tenancy.rs"))
}
