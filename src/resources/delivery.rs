//! A trusted application binds immutable native transport names to revisions.
//! Calls run in the Laravel application scope with a fresh durable lease.
use super::*;
use laravel::{
    broadcast::{self, Channel},
    config::{broadcasting::ConnectionConfig, mail::MailerConfig},
    mail::{self, Mailable, Message},
};

pub struct Delivery {
    registry: Arc<SqliteRegistry>,
    routes: HashMap<TenantId, (RegistryRevision, String, String)>,
}
struct Notice {
    from: String,
    body: String,
}
impl Mailable for Notice {
    fn build(&self) -> laravel::Result<Message> {
        Ok(Message::new()
            .from(self.from.clone())
            .subject("Notification")
            .text(self.body.clone()))
    }
}

impl Delivery {
    /// One named Resend mailer and Reverb connection per tenant, sharing
    /// only the same configuration label. Do not expose the map to requests.
    pub fn new(
        registry: Arc<SqliteRegistry>,
        routes: Vec<(RegistryRevision, String, String)>,
    ) -> laravel::Result<Self> {
        registry.verifier().require_central()?;
        let mut names = std::collections::HashSet::new();
        let mut map = HashMap::new();
        for (rev, name, from) in routes {
            registry.verify_store_revision(&rev)?;
            label(&name)?;
            if !names.insert(name.clone())
                || from.contains(['\n', '\r'])
                || !from.contains('@')
                || map
                    .insert(rev.tenant_id().clone(), (rev, name, from))
                    .is_some()
            {
                return Err(denied());
            }
        }
        Ok(Self {
            registry,
            routes: map,
        })
    }
    fn route(&self, rev: &RegistryRevision) -> laravel::Result<(&str, &str)> {
        let (expected, name, from) = self.routes.get(rev.tenant_id()).ok_or_else(denied)?;
        if rev != expected {
            return Err(denied());
        }
        Ok((name, from))
    }
    pub async fn mail(&self, to: &str, body: &str) -> laravel::Result<()> {
        scoped_operation(&self.registry, async |rev| {
            let (name, from) = match self.route(rev) {
                Ok(route) => route,
                Err(error) => return Ok(Err(error)),
            };
            let cfg = laravel::config();
            let Some(MailerConfig::Resend(settings)) = cfg.mail.mailers.get(name) else {
                return Ok(Err(denied()));
            };
            if settings.key.is_empty() {
                return Ok(Err(denied()));
            }
            mail::to(to.to_owned())
                .mailer(name)
                .send(Notice {
                    from: from.into(),
                    body: body.into(),
                })
                .await
                .map_err(|_| denied())?;
            Ok(Ok(()))
        })
        .await
    }
    fn channel(
        &self,
        rev: &RegistryRevision,
        topic: &str,
        presence: bool,
    ) -> laravel::Result<Channel> {
        self.route(rev)?;
        label(topic)?;
        let name = format!(
            "tenant.{}.{}.{}",
            hex(&rev.tenant_id().canonical_bytes()),
            rev.number(),
            topic
        );
        if presence {
            Channel::presence(name)
        } else {
            Channel::private(name)
        }
    }
    /// The member policy must authenticate the actor independently of
    /// request channel text. Compare the entire prefixed wire name.
    pub async fn subscribe(
        &self,
        topic: &str,
        wire: &str,
        presence: bool,
        member: impl FnOnce(&TenantId, &str) -> Option<u64>,
    ) -> laravel::Result<String> {
        scoped(&self.registry, async |rev| {
            let channel = self.channel(rev, topic, presence)?;
            let prefix = if presence { "presence-" } else { "private-" };
            if wire.strip_prefix(prefix) != Some(channel.name()) {
                return Err(denied());
            }
            let user = member(rev.tenant_id(), topic)
                .filter(|id| *id != 0)
                .ok_or_else(denied)?;
            Ok(format!(
                "{}.{}.{}",
                hex(&rev.tenant_id().canonical_bytes()),
                rev.number(),
                user
            ))
        })
        .await
    }
    pub async fn publish(
        &self,
        topic: &str,
        public_id: u64,
        permit: impl FnOnce(&TenantId, &str) -> bool,
    ) -> laravel::Result<()> {
        scoped_operation(&self.registry, async |rev| {
            let preflight = (|| {
                let channel = self.channel(rev, topic, false)?;
                if !permit(rev.tenant_id(), topic) {
                    return Err(denied());
                }
                Ok((channel, self.route(rev)?.0))
            })();
            let (channel, name) = match preflight {
                Ok(target) => target,
                Err(error) => return Ok(Err(error)),
            };
            let cfg = laravel::config();
            let Some(ConnectionConfig::Reverb(reverb)) = cfg.broadcasting.connections.get(name)
            else {
                return Ok(Err(denied()));
            };
            if reverb.app_id.is_empty() || reverb.key.is_empty() || reverb.secret.is_empty() {
                return Ok(Err(denied()));
            }
            broadcast::private(channel.name())
                .send_now("updated", serde_json::json!({"id":public_id}))
                .via(name)
                .await
                .map_err(|_| denied())?;
            Ok(Ok(()))
        })
        .await
    }
}
