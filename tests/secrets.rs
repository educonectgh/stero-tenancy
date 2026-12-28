use rust_tenancy_lab::{
    Authority, run_central,
    secrets::Attribute,
    secrets::{Field, Vault},
};

#[tokio::test]
async fn feat_12_envelopes_are_bound_to_tenant_purpose_and_key_window() -> laravel::Result<()> {
    let issuer = Authority::new();
    let a = "school-a".parse()?;
    let b = "school-b".parse()?;
    let old = Vault::new(issuer.verifier(), &[1; 32], None)?;
    let bridge = Vault::new(issuer.verifier(), &[2; 32], Some(&[1; 32]))?;
    let new = Vault::new(issuer.verifier(), &[2; 32], None)?;
    assert!(Vault::new(issuer.verifier(), b"invalid", None).is_err());
    let marker = "synthetic-protected-field";
    assert!(old.seal(&a, Field::Attributes, marker).is_err());
    assert!(Attribute::named("billing.phone").is_err());
    for field in [
        Field::Attributes,
        Field::CredentialReference,
        Field::Application(Attribute::named("phone")?),
    ] {
        let envelope = run_central(issuer.grant_central()?, async {
            let data = old.seal(&a, field, marker)?;
            assert!(
                bridge
                    .open(&a, Field::Application(Attribute::named("address")?), &data)
                    .is_err()
            );
            let stored = serde_json::to_string(&data)?;
            assert!(!stored.contains(marker));
            let reloaded: String = serde_json::from_str(&stored)?;
            let protected = bridge.open(&a, field, &reloaded)?;
            assert_eq!(protected.expose(), marker);
            assert!(!format!("{protected:?}").contains(marker));
            assert!(bridge.open(&b, field, &data).is_err());
            let other = match field {
                Field::Attributes => Field::CredentialReference,
                _ => Field::Attributes,
            };
            assert!(bridge.open(&a, other, &data).is_err());
            let damaged = format!("{}!", data);
            assert!(
                !format!("{:?}", bridge.open(&a, field, &damaged).unwrap_err()).contains(&data)
            );
            assert!(new.open(&a, field, &data).is_err());
            let fresh = bridge.rewrap(&a, field, &data)?;
            assert!(old.open(&a, field, &fresh).is_err());
            assert_eq!(new.open(&a, field, &fresh)?.expose(), marker);
            Ok::<_, laravel::Error>(fresh)
        })
        .await??;
        assert!(
            run_central(Authority::new().grant_central()?, async {
                new.open(&a, field, &envelope)
            })
            .await?
            .is_err()
        );
    }
    Ok(())
}
