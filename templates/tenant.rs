use stero_tenancy::{TenantModel, provider::IdGeneration};

/// Application-owned logical tenant record. The configured central registry
/// remains the authority for allocation, revisions and admission.
#[derive(Clone)]
pub struct Tenant {
    pub id: String,
}

impl Tenant {
    /// Choose the ID format here. The stored key is always a string.
    pub fn id_generation() -> IdGeneration {
        IdGeneration::Builtin(stero_tenancy::persistent_registry::BuiltinIdGenerator::UuidV7)
    }
}

impl TenantModel for Tenant {
    type Key = String;
    fn tenant_key(&self) -> &Self::Key {
        &self.id
    }
}
