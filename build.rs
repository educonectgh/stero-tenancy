fn main() {
    #[cfg(feature = "installer")]
    {
        println!("cargo:rerun-if-changed=Cargo.toml");
        let manifest = include_str!("Cargo.toml")
            .parse::<toml_edit::DocumentMut>()
            .expect("parse the Stero Tenancy manifest");
        let version = manifest["dependencies"]["laravel"]["version"]
            .as_str()
            .and_then(|version| version.strip_prefix('='))
            .expect("pin the Laravel Rust dependency to an exact version");
        println!("cargo:rustc-env=LARAVEL_RUST_VERSION={version}");
    }
}
