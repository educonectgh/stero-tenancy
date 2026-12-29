//! Inspect real Rust expressions and splice only the new builder calls.
//! Reprinting a syntax tree would discard comments and reformat user code.
use syn::{
    Expr, FnArg, Item, Lit, Meta, ReturnType, Stmt, Type, UseTree,
    visit::{self, Visit},
};

const PROVIDER: &str = "
        .with_providers(|providers| {
            providers.add(rust_tenancy_lab::provider::TenancyConsoleProvider::default());
        })";
const CONFIG: &str = "
        .with_config(tenancy_config::configure)";
const MODULE: &str = "
#[path = \"config/tenancy.rs\"]
mod tenancy_config;
";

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
    configs: usize,
}

impl<'ast> Visit<'ast> for Registrations {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "add"
            && let Some(mut provider) = call.args.first()
        {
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

pub fn register(source: &str, function: &str) -> Result<String, &'static str> {
    let file = syn::parse_file(source).map_err(|_| "cannot parse Rust source")?;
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
    while let Expr::MethodCall(method) = expr {
        if method.method == "with_providers" {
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
