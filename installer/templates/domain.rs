use laravel::str::Uuid;
use rust_tenancy_lab::TenantDomain;

/// Domain ownership is checked by the authoritative directory, never by
/// the mere existence of this application record.
#[derive(Clone)]
pub struct Domain {
    pub tenant_id: Uuid,
    pub domain: String,
}

impl TenantDomain for Domain {
    type Key = Uuid;
    fn tenant_key(&self) -> &Self::Key {
        &self.tenant_id
    }
    fn domain(&self) -> &str {
        &self.domain
    }
}
