//! Inspect real Rust expressions and splice only the new builder calls.
//! Reprinting a syntax tree would discard comments and reformat user code.
use syn::{
    Expr, Item, Stmt,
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
    if file.items.iter().any(|item| {
        matches!(item, Item::Fn(f)
        if f.sig.ident == "configure" && f.sig.inputs.len() == 2
            && !matches!(f.vis, syn::Visibility::Inherited))
    }) {
        Ok(())
    } else {
        Err("expected pub fn configure(&mut Config, &Env), left unchanged")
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
            let mut path = name.path.segments.iter().rev();
            if path.next().is_some_and(|s| s.ident == "configure")
                && path
                    .next()
                    .is_some_and(|s| s.ident == "tenancy_config" || s.ident == "tenancy")
            {
                found.configs += 1;
            }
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
