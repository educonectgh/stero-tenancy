//! Fixed operations only. Selection, policy, receipts and exit codes stay in FleetCommand.
use super::{Console, FleetCommand, clap};

#[derive(clap::Args)]
#[group(required = true, multiple = false)]
struct Targets {
    /// Select all eligible tenants.
    #[arg(long)]
    all: bool,
    /// Select an exact tenant ID. Repeat for multiple tenants.
    #[arg(long)]
    tenant: Vec<String>,
}

impl Targets {
    fn select(self, operation: &str) -> FleetCommand {
        FleetCommand {
            command: operation.into(),
            central: false,
            all: self.all,
            tenant: self.tenant,
            status: None,
            args: Vec::new(),
        }
    }
}

/// List the selected tenants by status.
#[derive(clap::Parser)]
#[command(name = "tenancy:list")]
pub(crate) struct List {
    #[command(flatten)]
    targets: Targets,
    /// Filter by active (default), retired or pending.
    #[arg(long)]
    status: Option<String>,
}

#[laravel::console::command]
impl List {
    async fn handle(self, console: &mut Console) -> u8 {
        let mut request = self.targets.select("list");
        request.status = self.status;
        request.run_configured(console).await
    }
}

#[derive(clap::Args)]
#[group(multiple = false)]
struct MigrationTargets {
    /// Select all eligible tenants (default).
    #[arg(long)]
    all: bool,
    /// Limit migrations to these tenant IDs.
    #[arg(long)]
    tenant: Vec<String>,
}

impl MigrationTargets {
    fn select(self, operation: &str) -> FleetCommand {
        Targets {
            all: self.all || self.tenant.is_empty(),
            tenant: self.tenant,
        }
        .select(operation)
    }
}

macro_rules! operation {
    ($ty:ident, $targets:ty, $name:literal, $op:literal, $help:literal, $flag:ident, $option:literal, $hint:literal) => {
        #[doc = $help]
        #[derive(clap::Parser)]
        #[command(name = $name)]
        pub(crate) struct $ty {
            #[command(flatten)]
            targets: $targets,
            /// Show planned changes without applying them.
            #[arg(long)]
            preview: bool,
            #[doc = $hint]
            #[arg(long)]
            $flag: bool,
        }

        #[laravel::console::command]
        impl $ty {
            async fn handle(self, console: &mut Console) -> u8 {
                let mut request = self.targets.select($op);
                if self.preview {
                    request.args.push("--preview".into());
                }
                if self.$flag {
                    request.args.push($option.into());
                }
                request.run_configured(console).await
            }
        }
    };
}

operation!(
    Migrate,
    MigrationTargets,
    "tenancy:migrate",
    "migrate",
    "Run pending migrations for all eligible tenants unless --tenant is supplied.",
    include_pending,
    "--include-pending",
    "Include pending allocations on supported pools."
);
operation!(
    Fresh,
    Targets,
    "tenancy:fresh",
    "fresh",
    "Rebuild managed reversible migrations. Choose --preview or --confirm.",
    confirm,
    "--confirm",
    "Confirm rebuilding managed tenant tables."
);

/// Run outstanding tenant seeders.
#[derive(clap::Parser)]
#[command(name = "tenancy:seed")]
pub(crate) struct Seed {
    #[command(flatten)]
    targets: Targets,
    /// Show pending seeders without executing them.
    #[arg(long)]
    preview: bool,
}

#[laravel::console::command]
impl Seed {
    async fn handle(self, console: &mut Console) -> u8 {
        let mut request = self.targets.select("seed");
        if self.preview {
            request.args.push("--preview".into());
        }
        request.run_configured(console).await
    }
}
