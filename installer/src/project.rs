//! The application's compiled provider owns command registration and policy.
//! Forward arguments as OS strings, including separators and nested commands.
use super::{Command, ExitCode, Value, application_package, check_manifest, io};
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
    let package = application_package(&root)?;
    check_manifest(&package, false)?;
    let bins: Vec<_> = package["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|target| target["kind"][0] == "bin")
        .filter_map(|target| target["name"].as_str())
        .collect();
    let bin = match (package["default_run"].as_str(), bins.as_slice()) {
        (Some(name), _) => name,
        (None, [name]) => *name,
        _ => {
            return Err(io::Error::other(
                "Set default-run in the Laravel application's Cargo.toml",
            ));
        }
    };
    // Cargo run replays compiler warnings on stderr, even with --quiet.
    // Separate build diagnostics from the host's live output and input.
    let build = Command::new("cargo")
        .args([
            "build",
            "--quiet",
            "--locked",
            "--message-format=json",
            "--bin",
            bin,
        ])
        .output()?;
    let mut executable = None;
    for line in build.stdout.split(|byte| *byte == b'\n') {
        let Ok(event) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if !build.status.success()
            && let Some(message) = event["message"]["rendered"].as_str()
        {
            eprint!("{message}");
        }
        if event["reason"] == "compiler-artifact"
            && event["package_id"] == package["id"]
            && event["target"]["name"] == bin
            && event["target"]["kind"][0] == "bin"
        {
            executable = event["executable"].as_str().map(str::to_owned);
        }
    }
    if !build.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&build.stderr).into_owned(),
        ));
    }
    let executable = executable
        .ok_or_else(|| io::Error::other("Cargo did not build the Laravel application binary"))?;
    let status = Command::new(executable).args(args).status()?;
    Ok(status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from))
}
