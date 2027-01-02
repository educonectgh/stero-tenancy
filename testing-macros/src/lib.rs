use proc_macro::TokenStream;
use quote::quote;
use syn::{FnArg, ItemFn, Path, ReturnType, parse_macro_input, parse_quote};

/// Borrow a test world from the supplied suite (default: crate::app::TENANCY).
#[proc_macro_attribute]
pub fn tenant_test(args: TokenStream, item: TokenStream) -> TokenStream {
    let suite: Path = if args.is_empty() {
        parse_quote!(crate::app::TENANCY)
    } else {
        parse_macro_input!(args as Path)
    };
    let mut function = parse_macro_input!(item as ItemFn);
    let sig = &mut function.sig;
    let Some(FnArg::Typed(arg)) = sig.inputs.pop().map(|pair| pair.into_value()) else {
        return syn::Error::new_spanned(sig, "expected async fn test(app: TestApp)")
            .into_compile_error()
            .into();
    };
    if sig.asyncness.is_none() || !sig.inputs.is_empty() {
        return syn::Error::new_spanned(sig, "expected async fn test(app: TestApp)")
            .into_compile_error()
            .into();
    }
    if matches!(sig.output, ReturnType::Default) {
        sig.output = parse_quote!(-> ::laravel::Result<()>);
    }
    function
        .block
        .stmts
        .insert(0, parse_quote!(let #arg = #suite.test().await?;));
    quote!(#[::laravel::test] #function).into()
}
