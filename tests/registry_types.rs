use stero_tenancy::TenantId;
use stero_tenancy::persistent_registry::{
    RegistryError, RegistryRecord, RegistryRevision, TenantMetadata,
};

#[test]
fn metadata_parses_and_exposes_application_properties() {
    let metadata = TenantMetadata::parse(r#"{"plan":"trial","limits":{"seats":5}}"#).unwrap();

    assert_eq!(metadata.properties()["plan"], "trial");
    assert_eq!(metadata.properties()["limits"]["seats"], 5);
}

#[test]
fn metadata_rejects_reserved_fields() {
    for key in [
        "id",
        "tenant_id",
        "identity",
        "registry_id",
        "revision",
        "generation",
        "active",
        "status",
        "metadata",
        "primary_domain",
        "domains",
        "TeNaNt_Id",
        "__internal",
    ] {
        assert_eq!(
            TenantMetadata::parse(&format!(r#"{{"{key}":null}}"#)),
            Err(RegistryError::InvalidMetadata),
            "expected reserved field {key} to be rejected",
        );
    }
}

#[test]
fn metadata_debug_redacts_values() {
    let metadata = TenantMetadata::parse(r#"{"label":"synthetic-value"}"#).unwrap();

    assert_eq!(format!("{metadata:?}"), "TenantMetadata { .. }");
}

#[test]
fn record_and_revision_accessors_are_public() {
    let _: fn(&RegistryRecord) -> &RegistryRevision = RegistryRecord::revision;
    let _: fn(&RegistryRecord) -> &TenantId = RegistryRecord::tenant_id;
    let _: fn(&RegistryRecord) -> bool = RegistryRecord::is_active;
    let _: fn(&RegistryRecord) -> &TenantMetadata = RegistryRecord::metadata;
    let _: fn(&RegistryRevision) -> &TenantId = RegistryRevision::tenant_id;
    let _: fn(&RegistryRevision) -> i64 = RegistryRevision::number;
}
