//! Tenant-scoped roles and a checked reader for private media.
use super::{Identity, Store, denied, label};
use laravel::http::{HeaderValue, Middleware, Next, Request, Response, StatusCode, header};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Default, Deserialize, Serialize)]
struct Grants {
    members: BTreeMap<String, BTreeSet<String>>,
    objects: BTreeMap<String, String>,
}

pub struct Permissions {
    store: Store,
    namespace: String,
    roles: BTreeMap<String, BTreeSet<String>>,
}

impl Permissions {
    /// Configure a trusted role manifest. Use matching manifests on all nodes.
    pub fn new(
        store: Store,
        name: &str,
        roles: BTreeMap<String, BTreeSet<String>>,
    ) -> laravel::Result<Self> {
        store.registry().verifier()?.require_central()?;
        label(name)?;
        if roles.is_empty() {
            return Err(denied());
        }
        for (role, permissions) in &roles {
            label(role)?;
            for permission in permissions {
                label(permission)?;
            }
        }
        Ok(Self {
            store,
            namespace: format!("permissions:{name}"),
            roles,
        })
    }

    /// Replace one authenticated user's roles. Only expose this through
    /// separately authorized tenant administration. Empty roles revoke access.
    pub async fn assign(&self, identity: &Identity, roles: &[&str]) -> laravel::Result<()> {
        if roles.iter().any(|role| !self.roles.contains_key(*role)) {
            return Err(denied());
        }
        let member = member_key(identity)?;
        self.store
            .update(&self.namespace, false, |state: &mut Grants| {
                if roles.is_empty() {
                    state.members.remove(&member);
                } else {
                    state.members.insert(
                        member.clone(),
                        roles.iter().map(|role| (*role).into()).collect(),
                    );
                }
                Ok(())
            })
            .await
    }

    /// Pass the identity verified by the application guard. Read current
    /// assignments from the authoritative scoped store on every decision.
    pub async fn allows(&self, identity: &Identity, permission: &str) -> laravel::Result<bool> {
        let member = member_key(identity)?;
        self.store
            .read(&self.namespace, |state: Grants| {
                Ok(self.allowed(&state, &member, permission))
            })
            .await
    }

    /// Protect a tenant route after durable admission and authentication.
    /// The permission is fixed by route configuration and the identity comes
    /// from the authenticated request extension.
    pub fn require_permission(
        self: &Arc<Self>,
        permission: &str,
    ) -> laravel::Result<RequirePermission> {
        if !self
            .roles
            .values()
            .any(|grants| grants.contains(permission))
        {
            return Err(denied());
        }
        Ok(RequirePermission {
            permissions: self.clone(),
            permission: permission.to_owned(),
        })
    }

    fn allowed(&self, state: &Grants, member: &str, permission: &str) -> bool {
        state.members.get(member).is_some_and(|roles| {
            roles.iter().any(|role| {
                self.roles
                    .get(role)
                    .is_some_and(|grants| grants.contains(permission))
            })
        })
    }
}

pub struct RequirePermission {
    permissions: Arc<Permissions>,
    permission: String,
}

impl Middleware for RequirePermission {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let mut response = match request.extension::<Identity>() {
            Some(identity) if self.permissions.allows(identity, &self.permission).await? => {
                next.run(request).await
            }
            Some(_) => Response::new(StatusCode::FORBIDDEN),
            None => Response::new(StatusCode::UNAUTHORIZED),
        };
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Ok(response)
    }
}

fn member_key(identity: &Identity) -> laravel::Result<String> {
    match identity {
        Identity::Local { user } if *user != 0 => Ok(format!("local:{user}")),
        Identity::Shared { issuer, user } if *user != 0 => {
            label(issuer)?;
            Ok(format!("shared:{issuer}:{user}"))
        }
        _ => Err(denied()),
    }
}

#[cfg(unix)]
pub struct Media {
    permissions: std::sync::Arc<Permissions>,
    disk: std::sync::Arc<super::Disk>,
    binding: String,
}

#[cfg(unix)]
impl Media {
    pub fn new(
        permissions: std::sync::Arc<Permissions>,
        disk: std::sync::Arc<super::Disk>,
    ) -> laravel::Result<Self> {
        let registry = permissions.store.registry();
        registry.verifier()?.require_central()?;
        let binding = disk.binding(registry)?.to_owned();
        Ok(Self {
            permissions,
            disk,
            binding,
        })
    }

    /// An omitted ACL denies access. Keep this method and raw disk writes
    /// behind separate application authorization.
    pub async fn set_acl(&self, object: &str, permission: Option<&str>) -> laravel::Result<()> {
        let key = self.object_key(object)?;
        if let Some(permission) = permission {
            label(permission)?;
            if !self
                .permissions
                .roles
                .values()
                .any(|role| role.contains(permission))
            {
                return Err(denied());
            }
        }
        self.permissions
            .store
            .update(&self.permissions.namespace, false, |state: &mut Grants| {
                if let Some(permission) = permission {
                    state.objects.insert(key.clone(), permission.into());
                } else {
                    state.objects.remove(&key);
                }
                Ok(())
            })
            .await
    }

    pub async fn stream(
        &self,
        identity: &Identity,
        object: &str,
        output: impl std::io::Write + Send,
    ) -> laravel::Result<u64> {
        let key = self.object_key(object)?;
        let member = member_key(identity)?;
        let allowed = self
            .permissions
            .store
            .read(&self.permissions.namespace, |state: Grants| {
                Ok(state.objects.get(&key).is_some_and(|permission| {
                    self.permissions.allowed(&state, &member, permission)
                }))
            })
            .await?;
        if !allowed {
            return Err(denied());
        }
        self.disk.stream(object, output).await
    }

    fn object_key(&self, object: &str) -> laravel::Result<String> {
        super::disk::filename(object)?;
        Ok(format!("{}:{object}", self.binding))
    }
}
