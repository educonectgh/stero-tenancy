//! The application's compiled provider owns command registration and policy.
//! Forward arguments as OS strings, including separators and nested commands.
use super::{Command, ExitCode, application_package, check_manifest, io};
use std::ffi::OsString;

pub fn dispatch(mut args: Vec<OsString>) -> Option<io::Result<ExitCode>> {
    let command = args.iter().position(|arg| !is_global_option(arg))?;
    match args[command].to_str()? {
        "tenancy:install" if args.get(command + 1).is_some_and(|s| s == "--app") => {
            args.remove(command + 1);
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

fn is_global_option(arg: &OsString) -> bool {
    let Some(arg) = arg.to_str() else {
        return false;
    };
    // Laravel's pinned console accepts these flags before the subcommand.
    matches!(arg, "--no-interaction" | "--quiet" | "--verbose")
        || arg.strip_prefix('-').is_some_and(|flags| {
            !flags.is_empty() && flags.bytes().all(|flag| matches!(flag, b'n' | b'q' | b'v'))
        })
}

fn run(args: Vec<OsString>) -> io::Result<ExitCode> {
    let root = std::env::current_dir()?;
    if !root.join("Cargo.toml").is_file() {
        return Err(io::Error::other(
            "Run this command from a trusted Laravel application directory",
        ));
    }
    let package = application_package(&root)?;
    check_manifest(&package, false)?;
    let name = package["name"].as_str().ok_or_else(|| {
        io::Error::other("Cargo metadata did not identify the application package")
    })?;
    // Keep Cargo's runtime environment, library paths and configured runner.
    let status = Command::new("cargo")
        .current_dir(root)
        .args(["run", "--quiet", "--locked", "--package", name, "--"])
        .args(args)
        .status()?;
    Ok(status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from))
}
