use stero_tenancy::TenantDomain;

/// Domain ownership is checked by the authoritative directory, never by
/// the mere existence of this application record.
#[derive(Clone)]
pub struct Domain {
    pub tenant_id: String,
    pub domain: String,
}

impl TenantDomain for Domain {
    type Key = String;
    fn tenant_key(&self) -> &Self::Key {
        &self.tenant_id
    }
    fn domain(&self) -> &str {
        &self.domain
    }
}
