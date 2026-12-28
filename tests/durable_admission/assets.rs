use super::*;
use laravel::crypt::{Cipher, Encrypter};
use rust_tenancy_lab::resources::{AssetPolicy, Disk};
use std::time::Duration;
async fn assets(f: &Fixture, root: &Path) -> laravel::Result<(Disk, AssetPolicy)> {
    let node = &f.first;
    run_central(node.issuer.grant_central()?, async {
        let record = node.registry.get(&f.ids[0]).await?.unwrap();
        let record = node
            .registry
            .replace_domains(record.revision(), &["a.test"])
            .await?;
        let disk = Disk::new(node.registry.clone(), root, "local", "downloads")?;
        let key = || Encrypter::new([5; 32], Cipher::Aes256Gcm).unwrap();
        assert!(
            disk.asset_policy(record.revision(), "//evil", vec![], key())
                .await
                .is_err()
        );
        let policy = disk
            .asset_policy(
                record.revision(),
                "files",
                vec!["logo.png".into(), "other.png".into()],
                key(),
            )
            .await?;
        Ok((disk, policy))
    })
    .await?
}

#[tokio::test]
async fn res_06_private_delivery() -> laravel::Result<()> {
    let f = Fixture::new().await;
    let dir = tempfile::tempdir()?;
    let (disk, p) = assets(&f, dir.path()).await?;
    run_durable_tenant(f.first.grant(&f.ids[0]).await, async {
        disk.put("private", &b"private"[..]).await?;
        for name in ["private", "../logo.png", "logo.png"] {
            assert!(
                disk.temporary_asset(&p, name, Duration::from_secs(20))
                    .await
                    .is_err()
            );
        }
        disk.put("logo.png", &b"logo"[..]).await?;
        let url = disk
            .temporary_asset(&p, "logo.png", Duration::from_secs(20))
            .await?;
        let response = disk.download(&p, "logo.png", &url).await?;
        assert_eq!(response.headers()["cache-control"], "private, no-store");
        Ok(())
    })
    .await
}

#[tokio::test]
async fn res_07_temporary_links() -> laravel::Result<()> {
    let f = Fixture::new().await;
    let dir = tempfile::tempdir()?;
    let (disk, p) = assets(&f, dir.path()).await?;
    let url = run_durable_tenant(f.first.grant(&f.ids[0]).await, async {
        disk.put("logo.png", &b"logo"[..]).await?;
        disk.put("other.png", &b"other"[..]).await?;
        let url = disk
            .temporary_asset(&p, "logo.png", Duration::from_secs(1))
            .await?;
        assert!(
            disk.download(&p, "other.png", &url.replace("logo", "other"))
                .await
                .is_err()
        );
        assert!(
            disk.download(&p, "logo.png", &url.replace("a.test", "b.test"))
                .await
                .is_err()
        );
        Ok(url)
    })
    .await?;
    run_durable_tenant(f.first.grant(&f.ids[1]).await, async {
        assert!(disk.download(&p, "logo.png", &url).await.is_err());
        Ok(())
    })
    .await?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    run_durable_tenant(f.first.grant(&f.ids[0]).await, async {
        assert!(disk.download(&p, "logo.png", &url).await.is_err());
        Ok(())
    })
    .await
}
