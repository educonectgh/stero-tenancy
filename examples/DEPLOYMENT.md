# Local deployment lab

Run from the repository root on Linux with Rust 1.100.1 and Docker or Podman. Preload the PostgreSQL 18.7 and Redis 7 Alpine images shown below. The runner uses installed images and publishes both services on random loopback ports.

```sh
docker pull docker.io/library/postgres:18.7
docker pull docker.io/library/redis:7-alpine
sh examples/deployment_lab.sh
```

For Podman, use `podman pull` and run `TENANCY_CONTAINER_ENGINE=podman sh examples/deployment_lab.sh`. The script creates disposable containers, seeds two PostgreSQL databases with distinct restricted roles, and runs [the Rust probe](deployment_lab.rs) against those databases, a temporary SQLite registry, and a named Laravel Redis connection. It removes its containers after the run. All credentials and records are synthetic.

A successful run reports isolated SQL rows and Redis values for overlapping tenant keys, rejection of missing or malformed ports, and failed readiness for each stopped service. The probe requires both ports and reports ready only after checked tenant reads and cache operations succeed. It exits nonzero on errors or timeout. It uses no local fallback database or cache.

## Operational boundaries

- **Deploy and check health.** Keep the registry and its guard on a trusted local filesystem. Use restricted per-tenant database roles, verified TLS on remote database connections, and a private Redis endpoint with restricted credentials and key access. Obtain credentials from the application secret store. Delay traffic until the exact configured database and Redis connections respond through the guarded application paths. Keep readiness output free of credentials, topology details and tenant data. The probe uses plaintext on loopback fixtures only.
- **Drain and rotate.** Stop admission and producers, allow admitted work to settle, and check durable drain status before changing physical mappings. Stop workers and reconcile unknown outcomes offline. Rotate the registry revision and rebuild catalogs for new credentials or placement. Keep an old queue verification key only for the documented overlap, and retire it promptly. [Recovery policy](../docs/adr/0005-offline-reconciliation.md) · [Queue key rotation](../src/README.md#standalone-id-only-queue)
- **Backup and restore.** Quiesce writers and take consistent, access-controlled snapshots of the central registry, its guard file, owned databases, required Redis state and queue transport. Use supported database backup tools and record versions and bindings. Restore into isolated storage and validate ownership, schema and drain state before traffic. A registry restore can roll back replay claims. Revoke pre-restore queue keys before starting workers and invalidate affected sessions or tokens. Verify the recovery procedure against synthetic fixtures before using it operationally.

This lab exercises PostgreSQL, SQLite and Redis. The package's MySQL and MariaDB fixtures are separate. The run does not exercise production TLS rollout, backup restoration or a multi-host deployment.
