use super::*;

enum Decision {
    Run(Slot),
    Return(Claim),
    Empty,
}

impl<P: Provisioner> Pool<P> {
    pub(super) async fn available(&self, tx: &mut Transaction<'_>) -> Result<u32> {
        let n = tx
            .query(
                "SELECT COUNT(*) FROM tenancy_slots WHERE pool=? AND request_id IS NULL
            AND (stage='preparing' OR (stage='ready' AND created>?))",
            )
            .bind(&self.config.name)
            .bind(self.cutoff()?)
            .scalar::<i64>()
            .await?;
        Ok(n.ok_or_else(invalid)?.try_into()?)
    }

    pub(super) fn cutoff(&self) -> Result<i64> {
        Ok(now()? - i64::try_from(self.config.lifetime.as_millis())?)
    }

    pub(super) async fn capacity(&self, tx: &mut Transaction<'_>) -> Result<bool> {
        let n=tx.query("SELECT COUNT(*) FROM tenancy_slots WHERE pool=? AND stage IN ('claiming','preparing')")
            .bind(&self.config.name).scalar::<i64>().await?.ok_or_else(invalid)?;
        Ok(n < i64::from(self.config.concurrency))
    }

    pub(super) async fn reserve(
        &self,
        tx: &mut Transaction<'_>,
        supplied: Option<&TenantId>,
        queued: bool,
    ) -> Result<Slot> {
        let id = match supplied {
            Some(id) => id.clone(),
            None => BuiltinIdGenerator::UuidV7.generate()?,
        };
        if self.registry.read_record(tx, &id).await?.is_some() {
            return Err(RegistryError::DuplicateIdentity.into());
        }
        let time = now()?;
        tx.query("INSERT INTO tenancy_slots(identity,pool,stage,created,changed,profile) VALUES(?,?,?,?,?,?)")
            .bind(id.canonical_bytes()).bind(&self.config.name).bind(if queued{"queued"}else{"preparing"})
            .bind(time).bind(time).bind(self.config.defaults.encode()?).statement().await?;
        emit(
            tx,
            &id,
            if queued {
                EventKind::Queued
            } else {
                EventKind::Preparing
            },
        )
        .await?;
        slot(tx, &self.config.name, &id).await
    }

    /// Claim the oldest unexpired allocation, applying the configured fallback.
    pub async fn claim(&self, signup: &Registration) -> Result<Claim> {
        self.register(signup, None).await
    }

    /// An explicitly chosen physical ID always provisions a fresh allocation.
    pub async fn create_with_id(&self, signup: &Registration, id: &TenantId) -> Result<Claim> {
        self.register(signup, Some(id)).await
    }

    async fn register(&self, signup: &Registration, supplied: Option<&TenantId>) -> Result<Claim> {
        label(&signup.external)?;
        label(&signup.request_id)?;
        let domain = signup
            .domain
            .as_deref()
            .map(domains::normalize)
            .transpose()?;
        let mut attrs = self.config.defaults.properties().clone();
        attrs.extend(signup.metadata.properties().clone());
        let profile = TenantMetadata::new(serde_json::Value::Object(attrs))?.encode()?;
        let fingerprint = Sha256::digest(serde_json::to_vec(&(
            &signup.external,
            &domain,
            &profile,
            supplied.map(TenantId::canonical_bytes),
        ))?)
        .to_vec();
        let started = tokio::time::Instant::now();
        loop {
            let guard = self.registry.lock_provisioning()?;
            let decision=self.registry.transact(async |tx|{
                let pool=&self.config.name;
                let available=self.capacity(tx).await?;
                let existing=tx.query("SELECT identity FROM tenancy_slots WHERE request_id=?")
                    .bind(&signup.request_id).scalar::<Vec<u8>>().await?;
                if let Some(raw)=existing{
                    let id=TenantId::from_canonical_bytes(&raw)?;
                    let row=slot(tx,pool,&id).await?;
                    if row.fingerprint.as_ref()!=Some(&fingerprint){return Err(stale())}
                    return match row.stage.as_str(){
                        "active"=>Ok(Decision::Return(Claim::Active(self.registry.read_record(tx,&id).await?
                            .filter(RegistryRecord::is_active).ok_or_else(stale)?))),
                        "preparing"|"claiming"|"queued"=>Ok(Decision::Return(Claim::Pending(id))),
                        "retry" if available=>{
                            transition(tx,&row,"preparing",EventKind::Preparing).await?;
                            Ok(Decision::Run(slot(tx,pool,&id).await?))
                        }
                        _=>Err(stale())
                    }
                }
                if let Some(name)=&domain{
                    let taken=tx.query("SELECT domain FROM tenancy_domains WHERE domain=?
                        UNION ALL SELECT domain FROM tenancy_slots WHERE domain=? AND stage IN
                        ('claiming','preparing','queued','retry') LIMIT 1")
                        .bind(name).bind(name).scalar::<String>().await?;
                    if taken.is_some(){return Err(RegistryError::DomainConflict.into())}
                }
                let ready=if available && supplied.is_none(){
                    tx.query("SELECT identity FROM tenancy_slots WHERE pool=? AND stage='ready' AND created>?
                        ORDER BY created,identity LIMIT 1").bind(pool).bind(self.cutoff()?).scalar::<Vec<u8>>().await?
                }else{None};
                let row=if let Some(raw)=ready{
                    let row=slot(tx,pool,&TenantId::from_canonical_bytes(&raw)?).await?;
                    lifecycle::proposal(crate::events::PullingPendingTenant {
                        tenant: row.id()?, version: row.version,
                    }).await?;
                    transition(tx,&row,"claiming",EventKind::Claiming).await?;
                    row
                }else if available && (supplied.is_some()||matches!(self.config.fallback,Fallback::Provision)){
                    self.reserve(tx,supplied,false).await?
                }else if matches!(self.config.fallback,Fallback::Queue){
                    self.reserve(tx,supplied,true).await?
                }else{return Ok(Decision::Empty)};
                tx.query("UPDATE tenancy_slots SET request_id=?,fingerprint=?,profile=?,external=?,domain=NULLIF(?,'')
                    WHERE identity=?").bind(&signup.request_id).bind(&fingerprint).bind(&profile)
                    .bind(&signup.external).bind(domain.as_deref().unwrap_or("")).bind(&row.identity).statement().await?;
                if row.stage=="queued"{return Ok(Decision::Return(Claim::Pending(row.id()?)))}
                Ok(Decision::Run(slot(tx,pool,&row.id()?).await?))
            }).await?;
            match decision {
                Decision::Return(answer) => return Ok(answer),
                Decision::Run(row) => {
                    return Ok(Claim::Active(self.finish(row).await?.ok_or_else(stale)?));
                }
                Decision::Empty => {
                    drop(guard);
                    let Fallback::Wait(limit) = self.config.fallback else {
                        return Err(RegistryError::PoolUnavailable.into());
                    };
                    if started.elapsed() >= limit {
                        return Err(RegistryError::PoolUnavailable.into());
                    }
                    tokio::time::sleep(
                        Duration::from_millis(25).min(limit.saturating_sub(started.elapsed())),
                    )
                    .await;
                }
            }
        }
    }

    pub async fn drain_queue(&self) -> Result<u32> {
        let _guard = self.registry.lock_provisioning()?;
        let mut count = 0;
        for _ in 0..self.config.concurrency {
            let next = self
                .registry
                .transact(async |tx| {
                    if !self.capacity(tx).await? {
                        return Ok(None);
                    }
                    let pool = &self.config.name;
                    let Some(raw) = tx
                        .query(
                            "SELECT identity FROM tenancy_slots WHERE pool=? AND stage='queued'
                    ORDER BY created,identity LIMIT 1",
                        )
                        .bind(pool)
                        .scalar::<Vec<u8>>()
                        .await?
                    else {
                        return Ok(None);
                    };
                    let id = TenantId::from_canonical_bytes(&raw)?;
                    let row = slot(tx, pool, &id).await?;
                    transition(tx, &row, "preparing", EventKind::Preparing).await?;
                    Ok(Some(slot(tx, pool, &id).await?))
                })
                .await?;
            let Some(row) = next else { break };
            self.finish(row).await?;
            count += 1;
        }
        Ok(count)
    }
}
