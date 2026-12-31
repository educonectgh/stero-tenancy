use stero_tenancy::persistent_registry::{
    BuiltinIdGenerator, RegistryError, RegistryRecord, RegistryRevision, TenantIdGenerator,
    TenantMetadata,
};
use stero_tenancy::{TenantId, TenantKeyKind};

#[test]
fn builtin_generators_produce_tenant_ids_without_a_database() {
    for (generator, kind) in [
        (BuiltinIdGenerator::Uuid, TenantKeyKind::Uuid),
        (BuiltinIdGenerator::UuidV7, TenantKeyKind::Uuid),
        (BuiltinIdGenerator::Ulid, TenantKeyKind::Ulid),
        (
            BuiltinIdGenerator::RandomInteger,
            TenantKeyKind::SignedInteger,
        ),
        (
            BuiltinIdGenerator::RandomString { length: 32 },
            TenantKeyKind::Text,
        ),
        (
            BuiltinIdGenerator::RandomHex { bytes: 16 },
            TenantKeyKind::Text,
        ),
    ] {
        let id: TenantId = generator.generate().unwrap();
        assert_eq!(id.key_kind(), &kind, "generator {generator:?}");
        assert_eq!(id.namespace(), None, "generator {generator:?}");
    }
}

#[test]
fn builtin_generators_reject_invalid_lengths_without_a_database() {
    for generator in [
        BuiltinIdGenerator::RandomString { length: 0 },
        BuiltinIdGenerator::RandomString { length: 257 },
        BuiltinIdGenerator::RandomHex { bytes: 0 },
        BuiltinIdGenerator::RandomHex { bytes: 129 },
    ] {
        assert_eq!(
            generator.generate(),
            Err(RegistryError::InvalidGenerator),
            "generator {generator:?}",
        );
    }
}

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
