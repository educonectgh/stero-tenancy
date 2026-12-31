use laravel::str::Uuid;
use stero_tenancy::TenantModel;

/// Application-owned logical tenant record. The configured central registry
/// remains the authority for allocation, revisions and admission.
#[derive(Clone)]
pub struct Tenant {
    pub id: Uuid,
}

impl TenantModel for Tenant {
    type Key = Uuid;
    fn tenant_key(&self) -> &Self::Key {
        &self.id
    }
}
