//! The application's compiled provider owns command registration and policy.
//! Forward arguments as OS strings, including separators and nested commands.
use super::{Command, ExitCode, check_manifest, io};
use std::ffi::OsString;

pub fn dispatch(mut args: Vec<OsString>) -> Option<io::Result<ExitCode>> {
    match args.first()?.to_str()? {
        "tenancy:install" if args.get(1).is_some_and(|s| s == "--app") => {
            args.remove(1);
        }
        "tenancy:install" | "tenancy:skills" => return None,
        "list" => {
            if args.len() == 1 {
                println!("  tenancy:skills       Manage local project guidance");
                println!(
                    "  tenancy:install      Publish source files (use --app for registry installation)"
                );
                if !std::path::Path::new("Cargo.toml").exists() {
                    return Some(Ok(ExitCode::SUCCESS));
                }
            }
        }
        name if name.starts_with("tenancy:") => (),
        _ => return None,
    }
    Some(run(args))
}

fn run(args: Vec<OsString>) -> io::Result<ExitCode> {
    let root = std::env::current_dir()?;
    if !root.join("Cargo.toml").is_file() {
        return Err(io::Error::other(
            "Run this command from a trusted Laravel application directory",
        ));
    }
    check_manifest(&root, false)?;
    let status = Command::new("cargo")
        .args(["run", "--quiet", "--locked", "--"])
        .args(args)
        .status()?;
    Ok(status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from))
}
