//! Trusted synthetic issuers; no production identity or credential data.

use rust_tenancy_lab::{Authority, TenantGrant, TenantId};

pub fn authority(ids: &[&str]) -> Authority {
    let authority = Authority::new();
    for id in ids {
        authority.activate(&id.parse().unwrap()).unwrap();
    }
    authority
}

// HTTP-only integration tests use the issuer but not this manual grant helper.
#[allow(dead_code)]
pub fn grant(authority: &Authority, tenant: &TenantId) -> TenantGrant {
    let snapshot = authority.verifier().snapshot_tenant(tenant).unwrap();
    authority.grant_tenant(snapshot).unwrap()
}
