//! One independent, private local journal per registry. Every worker must use
//! the same directory, outside the database administrator's restore boundary.
use super::{
    ConnectionConfig, Driver, RegistryError, Transaction, generation, marker, verify_columns,
};
use crate::AuthorityVerifier;
use laravel::config::database::Source;
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

fn invalid() -> laravel::Error {
    RegistryError::InvalidStore.into()
}

#[derive(Clone)]
pub struct NativeProtection {
    directory: PathBuf,
    writer: Option<ConnectionConfig>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrityIncident {
    pub store_id: String,
    pub version: i64,
    pub confirmed: Option<i64>,
    pub pending: Option<i64>,
    pub epoch: String,
    pub operation: String,
    target: String,
    blocked: bool,
}

// The SQL transaction already writes (store, version, serial) atomically.
// Within one recovery epoch a successor can be reserved only once. Reusing
// a serial after a proven abort always requires a new epoch.
fn transition_id(store: &str, version: i64, serial: i64, epoch: &str) -> String {
    format!("{epoch}/{store}/{version}/{serial}")
}

impl IntegrityIncident {
    fn validate(&self) -> laravel::Result<()> {
        let serial = match (self.confirmed, self.pending) {
            (None, Some(0)) => 0,
            (Some(n), None) if n >= 0 => n,
            (Some(n), Some(next)) if n >= 0 && n.checked_add(1) == Some(next) => next,
            _ => return Err(invalid()),
        };
        if !(super::VERSION..=super::ADMISSION_VERSION).contains(&self.version)
            || !super::registry_uuid(&self.store_id)
            || !super::registry_uuid(&self.epoch)
            || self.operation != transition_id(&self.store_id, self.version, serial, &self.epoch)
        {
            return Err(invalid());
        }
        Ok(())
    }
}

pub(super) struct Locked {
    dir: File,
    path: PathBuf,
    pub(super) state: Option<IntegrityIncident>,
}

fn private(meta: &fs::Metadata) -> bool {
    meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o077 == 0
}

fn target(config: &ConnectionConfig) -> laravel::Result<String> {
    match &config.source {
        #[cfg(feature = "sqlite")]
        Source::Sqlite(o) => Ok(serde_json::to_string(&("sqlite", &o.filename))?),
        #[cfg(feature = "postgres")]
        Source::Postgres(o) => Ok(serde_json::to_string(&(
            "postgres",
            &o.host,
            o.port,
            &o.database,
        ))?),
        #[cfg(feature = "mysql")]
        Source::MySql(o) | Source::MariaDb(o) => Ok(serde_json::to_string(&(
            matches!(config.source, Source::MariaDb(_)),
            &o.host,
            o.port,
            &o.database,
        ))?),
        _ => Err(invalid()),
    }
}

impl NativeProtection {
    pub(crate) fn matches_binding(
        &self,
        directory: &Path,
        active: &ConnectionConfig,
        configured: &ConnectionConfig,
    ) -> laravel::Result<bool> {
        self.dir()?;
        Ok(self.directory == directory && target(active)? == target(configured)?)
    }
    pub(super) fn worker_guard(&self, store: &str) -> laravel::Result<PathBuf> {
        self.dir()?;
        super::super::recovery::guard(&self.directory.join("state"), store, false)
    }

    // A durable authorization to reconcile, never proof of a committed change.
    pub(super) fn record_review(&self, decision: impl serde::Serialize) -> laravel::Result<()> {
        let dir = self.dir()?;
        let path = self
            .directory
            .join(format!("review-{}", generation::new_registry_id()?));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(&serde_json::to_vec(&decision)?)?;
        file.sync_all()?;
        dir.sync_all()?;
        Ok(())
    }

    /// Operator-only first provisioning. Never recreate a lost journal.
    pub fn provision(path: &Path, writer: Option<ConnectionConfig>) -> laravel::Result<Self> {
        if !path.is_absolute() {
            return Err(invalid());
        }
        fs::DirBuilder::new().mode(0o700).create(path)?;
        File::open(path.parent().ok_or_else(invalid)?)?.sync_all()?;
        let this = Self::load(path, writer)?;
        Locked {
            dir: this.dir()?,
            path: path.to_owned(),
            state: None,
        }
        .persist()?;
        Ok(this)
    }
    pub fn load(path: &Path, writer: Option<ConnectionConfig>) -> laravel::Result<Self> {
        let this = Self {
            directory: path.to_owned(),
            writer,
        };
        this.dir()?;
        Ok(this)
    }
    fn dir(&self) -> laravel::Result<File> {
        let dir = File::open(&self.directory)?;
        let meta = dir.metadata()?;
        if !meta.is_dir() || !private(&meta) || self.directory.canonicalize()? != self.directory {
            return Err(invalid());
        }
        Ok(dir)
    }
    pub(super) async fn lock(&self) -> laravel::Result<Locked> {
        let dir = self.dir()?;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match dir.try_lock() {
                    Ok(()) => return Ok::<_, std::io::Error>(()),
                    Err(TryLockError::WouldBlock) => {
                        tokio::time::sleep(Duration::from_millis(2)).await
                    }
                    Err(TryLockError::Error(e)) => return Err(e),
                }
            }
        })
        .await
        .map_err(|_| std::io::Error::other("registry protection busy"))??;
        let path = self.directory.join("state");
        let meta = path.symlink_metadata()?;
        if !private(&meta) || !meta.is_file() || meta.nlink() != 1 || meta.len() > 16384 {
            return Err(invalid());
        }
        let state: Option<IntegrityIncident> =
            serde_json::from_slice(&fs::read(path)?).map_err(|_| invalid())?;
        if let Some(record) = &state {
            record.validate()?;
        }
        Ok(Locked {
            dir,
            path: self.directory.clone(),
            state,
        })
    }
    pub(super) fn runtime<'a>(
        &'a self,
        owner: &'a ConnectionConfig,
    ) -> laravel::Result<&'a ConnectionConfig> {
        let Some(writer) = self.writer.as_ref() else {
            #[cfg(feature = "sqlite")]
            if matches!(owner.source, Source::Sqlite(_)) {
                return Ok(owner);
            }
            return Err(invalid());
        };
        let distinct = match (&owner.source, &writer.source) {
            #[cfg(feature = "postgres")]
            (Source::Postgres(a), Source::Postgres(b)) => a.username != b.username,
            #[cfg(feature = "mysql")]
            (Source::MySql(a), Source::MySql(b)) | (Source::MariaDb(a), Source::MariaDb(b)) => {
                !a.username.eq_ignore_ascii_case(&b.username)
            }
            _ => false,
        };
        if distinct && target(owner)? == target(writer)? {
            Ok(writer)
        } else {
            Err(invalid())
        }
    }
    pub async fn incident(
        &self,
        authority: &AuthorityVerifier,
    ) -> laravel::Result<Option<IntegrityIncident>> {
        authority.require_central()?;
        let slot = self.lock().await?;
        authority.require_central()?;
        Ok(slot.state.filter(|s| s.blocked || s.pending.is_some()))
    }
    /// Offline only. Fence workers and independently establish the outcome
    /// before submitting the exact reviewed incident and confirmed serial.
    pub async fn reconcile(
        &self,
        authority: &AuthorityVerifier,
        owner: &ConnectionConfig,
        tenants: &[ConnectionConfig],
        reviewed: &IntegrityIncident,
        proven_serial: i64,
    ) -> laravel::Result<()> {
        crate::within_central(authority, async {
            // Match lease and receipt recovery: take the worker guard before
            // waiting for the journal, then recheck the incident under that lock.
            let _exclusive = if reviewed.version == super::ADMISSION_VERSION {
                reviewed.validate()?;
                Some(super::super::recovery::lock_stopped_workers(
                    &self.worker_guard(&reviewed.store_id)?,
                    &reviewed.store_id,
                )?)
            } else {
                None
            };
            let mut slot = self.lock().await?;
            if slot.state.as_ref() != Some(reviewed)
                || reviewed.target != target(owner)?
                || !(reviewed.blocked || reviewed.pending.is_some())
                || !(reviewed.confirmed == Some(proven_serial)
                    || reviewed.pending == Some(proven_serial))
            {
                return Err(invalid());
            }
            let (db, file) = super::connect(owner, tenants)?;
            db.transaction(async |tx| {
                crate::provider::central::verify_target(tx, db.configuration(), file.as_ref())
                    .await?;
                verify_columns(tx, reviewed.version).await?;
                super::verify_runtime(tx, reviewed.version, false).await?;
                let row = marker(tx, reviewed.version).await?;
                if row.store_id != reviewed.store_id || row.serial != proven_serial {
                    return Err(invalid());
                }
                authority.require_central()?;
                Ok::<_, laravel::Error>(())
            })
            .await?;
            authority.require_central()?;
            slot.write()?;
            let mut next = reviewed.clone();
            next.epoch = generation::new_registry_id()?;
            next.operation =
                transition_id(&next.store_id, next.version, proven_serial, &next.epoch);
            next.blocked = false;
            next.confirmed = Some(proven_serial);
            next.pending = None;
            slot.state = Some(next);
            slot.persist()
        })
        .await?
    }
}

impl Locked {
    fn write(&self) -> laravel::Result<PathBuf> {
        let tmp = self.path.join(generation::new_registry_id()?);
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&serde_json::to_vec(&self.state)?)?;
        file.sync_all()?;
        Ok(tmp)
    }
    fn persist(&self) -> laravel::Result<()> {
        fs::rename(self.write()?, self.path.join("state"))?;
        self.dir.sync_all()?;
        Ok(())
    }
    pub(super) fn ready(
        &self,
        config: &ConnectionConfig,
        version: i64,
    ) -> laravel::Result<&IntegrityIncident> {
        let id = target(config)?;
        self.state
            .as_ref()
            .filter(|s| {
                !s.blocked
                    && s.pending.is_none()
                    && s.confirmed.is_some()
                    && s.version == version
                    && id == s.target
            })
            .ok_or_else(invalid)
    }
    pub(super) fn enroll(
        &mut self,
        config: &ConnectionConfig,
        store: &str,
        version: i64,
    ) -> laravel::Result<String> {
        if self.state.is_some() {
            return Err(invalid());
        }
        if version == super::ADMISSION_VERSION {
            super::super::recovery::guard(&self.path.join("state"), store, true)?;
        }
        let epoch = generation::new_registry_id()?;
        self.state = Some(IntegrityIncident {
            store_id: store.to_owned(),
            version,
            confirmed: None,
            pending: Some(0),
            epoch: epoch.clone(),
            operation: transition_id(store, version, 0, &epoch),
            target: target(config)?,
            blocked: false,
        });
        self.persist()?;
        Ok(epoch)
    }
    pub(super) fn reserve(&mut self, serial: i64) -> laravel::Result<()> {
        let s = self.state.as_mut().ok_or_else(invalid)?;
        if s.confirmed.and_then(|n| n.checked_add(1)) != Some(serial)
            || s.pending.is_some()
            || s.blocked
        {
            return Err(invalid());
        }
        s.operation = transition_id(&s.store_id, s.version, serial, &s.epoch);
        s.pending = Some(serial);
        self.persist()
    }
    pub(super) fn confirm(&mut self) -> laravel::Result<()> {
        let s = self.state.as_mut().ok_or_else(invalid)?;
        s.confirmed = Some(s.pending.take().ok_or_else(invalid)?);
        self.persist()
    }
    pub(super) fn quarantine(&mut self) -> laravel::Result<()> {
        self.state.as_mut().ok_or_else(invalid)?.blocked = true;
        self.persist()
    }
}

pub(super) async fn verify_writer(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    let allowed=match tx.driver(){
        Driver::Sqlite=>true,
        Driver::Postgres=>tx.query("SELECT count(*) FROM pg_roles WHERE rolname=current_user AND NOT rolsuper AND NOT rolcreaterole AND NOT rolcreatedb
            AND NOT rolreplication AND NOT rolbypassrls
            AND NOT has_database_privilege(current_database(),'CREATE')
            AND NOT has_schema_privilege('public','CREATE')
            AND NOT has_database_privilege(current_database(),'TEMP')
            AND NOT has_table_privilege('public.tenancy_meta','INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER')
            AND NOT has_any_column_privilege('public.tenancy_meta','INSERT')
            AND NOT has_column_privilege('public.tenancy_meta','singleton','UPDATE')
            AND NOT has_column_privilege('public.tenancy_meta','store_id','UPDATE')
            AND NOT has_column_privilege('public.tenancy_meta','schema_version','UPDATE')
            AND NOT has_table_privilege('public.tenancy_meta','SELECT WITH GRANT OPTION,REFERENCES')
            AND NOT has_column_privilege('public.tenancy_meta','serial','UPDATE WITH GRANT OPTION')
            AND has_column_privilege('public.tenancy_meta','serial','UPDATE')
            AND has_table_privilege('public.tenancy_meta','SELECT')
            AND NOT EXISTS (SELECT FROM pg_auth_members WHERE member=current_user::regrole)")
            .scalar::<i64>().await?==Some(1),
        Driver::MySql|Driver::MariaDb=>{
            let roles=tx.query("SELECT COALESCE(CURRENT_ROLE(),'NONE')").scalar::<String>().await?;
            if roles.as_deref()!=Some("NONE"){return Err(invalid());}
            tx.query("SELECT COUNT(*) FROM (
                SELECT GRANTEE FROM information_schema.USER_PRIVILEGES WHERE PRIVILEGE_TYPE <> 'USAGE'
                UNION ALL SELECT GRANTEE FROM information_schema.SCHEMA_PRIVILEGES WHERE TABLE_SCHEMA=DATABASE()
                UNION ALL SELECT GRANTEE FROM information_schema.TABLE_PRIVILEGES WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='tenancy_meta' AND (PRIVILEGE_TYPE <> 'SELECT' OR IS_GRANTABLE='YES')
                UNION ALL SELECT GRANTEE FROM information_schema.COLUMN_PRIVILEGES WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='tenancy_meta' AND NOT (PRIVILEGE_TYPE='UPDATE' AND COLUMN_NAME='serial' AND IS_GRANTABLE='NO')
            ) denied WHERE GRANTEE=CONCAT(QUOTE(SUBSTRING_INDEX(CURRENT_USER(),'@',1)), '@', QUOTE(SUBSTRING_INDEX(CURRENT_USER(),'@',-1)))")
            .scalar::<i64>().await?==Some(0) && tx.query("SELECT COUNT(*) FROM (
                SELECT GRANTEE FROM information_schema.TABLE_PRIVILEGES WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='tenancy_meta' AND PRIVILEGE_TYPE='SELECT' AND IS_GRANTABLE='NO'
                UNION ALL SELECT GRANTEE FROM information_schema.COLUMN_PRIVILEGES WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='tenancy_meta' AND PRIVILEGE_TYPE='UPDATE' AND COLUMN_NAME='serial' AND IS_GRANTABLE='NO'
            ) required_grants WHERE GRANTEE=CONCAT(QUOTE(SUBSTRING_INDEX(CURRENT_USER(),'@',1)), '@', QUOTE(SUBSTRING_INDEX(CURRENT_USER(),'@',-1)))")
            .scalar::<i64>().await?==Some(2)
        }
    };
    if !allowed {
        return Err(invalid());
    }
    Ok(())
}
