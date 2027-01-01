//! Private local disks. Trusted bootstrap owns the root and its ancestors.
//! Tenant input is a single portable object name, never a path.
use super::*;
#[cfg(feature = "sqlite")]
mod lifecycle;

use laravel::crypt::Encrypter;

/// Private downloads only. Bind a distinct key to one disk and route.
/// The caller must authorize the tenant before resolving the policy.
pub struct AssetPolicy {
    disk: (u64, u64),
    revision: RegistryRevision,
    root: String,
    allowed: Vec<String>,
    key: Encrypter,
}

impl Disk {
    pub async fn asset_policy(
        &self,
        owner: &RegistryRevision,
        prefix: &str,
        allowed: Vec<String>,
        key: Encrypter,
    ) -> laravel::Result<AssetPolicy> {
        label(prefix)?;
        for name in &allowed {
            filename(name)?;
        }
        let root = crate::persistent_registry::urls::background_url(
            &self.registry.domains(owner).await?,
            &format!("/{prefix}/{}", hex(&owner.tenant_id().canonical_bytes())),
        )?;
        let info = self.root.metadata()?;
        Ok(AssetPolicy {
            disk: (info.dev(), info.ino()),
            revision: owner.clone(),
            root,
            allowed,
            key,
        })
    }

    pub async fn asset_url(&self, policy: &AssetPolicy, name: &str) -> laravel::Result<String> {
        filename(name)?;
        let info = self.root.metadata()?;
        if policy.disk != (info.dev(), info.ino()) || !policy.allowed.iter().any(|v| v == name) {
            return Err(denied());
        }
        scoped(&self.registry, async |rev| {
            if rev != &policy.revision {
                return Err(denied());
            }
            Ok(format!("{}/{name}", policy.root))
        })
        .await
    }

    pub async fn temporary_asset(
        &self,
        policy: &AssetPolicy,
        name: &str,
        ttl: Duration,
    ) -> laravel::Result<String> {
        let url = self.asset_url(policy, name).await?;
        self.with_dir(|dir| open(dir, name).map(drop)).await?;
        let ticket = policy.key.encrypt((
            "asset-v1",
            &url,
            self.registry.store_id(),
            policy.disk,
            policy.revision.number(),
            expires(ttl)?,
        ))?;
        Ok(format!("{url}?ticket={}", hex(ticket.as_bytes())))
    }

    /// Mount on an HTTPS-only GET route behind a trusted ingress. Reject
    /// conflicting origins and forwarded authorities, then admit the policy owner.
    /// The application supplies its request authorization decision.
    pub async fn serve_asset(
        &self,
        policy: &AssetPolicy,
        authority: &crate::durable::DurableAuthority,
        request: &laravel::http::Request,
        permit: impl FnOnce(&laravel::http::Request, &RegistryRevision) -> bool,
    ) -> laravel::http::Response {
        use laravel::http::{HeaderValue, Response, StatusCode, header};
        let result: laravel::Result<Response> = async {
            let headers = request.headers();
            if request.method().as_str() != "GET"
                || request.uri().scheme_str().is_some_and(|s| s != "https")
                || request
                    .uri()
                    .authority()
                    .is_some_and(|a| Some(a.as_str()) != request.header("host"))
                || headers.get_all(header::HOST).iter().count() != 1
                || headers.keys().any(|name| {
                    name.as_str() == "forwarded" || name.as_str().starts_with("x-forwarded-")
                })
                || !authority.registry().same(&self.registry)
                || !permit(request, &policy.revision)
            {
                return Err(denied());
            }
            let host = request.header("host").ok_or_else(denied)?;
            let path = request.uri().path_and_query().ok_or_else(denied)?.as_str();
            let url = format!("https://{host}{path}");
            let name = request.uri().path().rsplit('/').next().ok_or_else(denied)?;
            let grant = crate::run_central(authority.grant_central()?, async {
                let candidate = authority.observe(policy.revision.tenant_id()).await?;
                if candidate.revision() != &policy.revision {
                    return Err(denied());
                }
                Ok(authority.authorize(candidate)?)
            })
            .await??;
            crate::durable::run_durable_tenant(grant, self.download(policy, name, &url)).await
        }
        .await;
        result.unwrap_or_else(|_| {
            let mut denied = Response::new(StatusCode::NOT_FOUND);
            denied.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            denied
        })
    }

    /// The application passes the exact HTTPS request URL after trusted
    /// host validation. Never include query strings in request logging.
    pub async fn download(
        &self,
        policy: &AssetPolicy,
        name: &str,
        request: &str,
    ) -> laravel::Result<laravel::http::Response> {
        let expected = self.asset_url(policy, name).await?;
        let (base, encoded) = request.split_once("?ticket=").ok_or_else(denied)?;
        if base != expected
            || encoded.len() > 16384
            || !encoded.len().is_multiple_of(2)
            || !encoded
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(denied());
        }
        let raw = (0..encoded.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&encoded[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| denied())?;
        let (kind, url, store, disk, version, until): (
            String,
            String,
            String,
            (u64, u64),
            i64,
            u64,
        ) = policy
            .key
            .decrypt(std::str::from_utf8(&raw).map_err(|_| denied())?)
            .map_err(|_| denied())?;
        if kind != "asset-v1"
            || url != expected
            || store != self.registry.store_id()
            || disk != policy.disk
            || version != policy.revision.number()
            || clock()? >= until
        {
            return Err(denied());
        }
        let bytes = self.get_with_limit(name, 4_194_304).await?;
        Ok(laravel::http::Response::from_http(
            laravel::axum::response::IntoResponse::into_response((
                [
                    ("cache-control", "private, no-store"),
                    ("content-type", "application/octet-stream"),
                    ("content-disposition", "attachment"),
                    ("x-content-type-options", "nosniff"),
                ],
                bytes,
            )),
        ))
    }
}
use rustix::fs::{self, AtFlags, Mode, OFlags};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

pub struct Disk {
    registry: RegistryHandle,
    root: File,
    binding: String,
}

pub(super) fn filename(name: &str) -> laravel::Result<()> {
    if name.is_empty()
        || name.len() > 128
        || name.starts_with('.')
        || name.contains("..")
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
    {
        return Err(denied());
    }
    Ok(())
}

fn open(dir: &File, name: &str) -> laravel::Result<File> {
    let file = File::from(fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(denied());
    }
    Ok(file)
}

fn write_atomic(
    dir: &File,
    name: &str,
    work: impl FnOnce(&mut File) -> laravel::Result<()>,
) -> laravel::Result<()> {
    if fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).is_ok() {
        open(dir, name)?;
    }
    let tmp = format!(".{}", nonce()?);
    let mut file = File::from(fs::openat(
        dir,
        tmp.as_str(),
        OFlags::WRONLY | OFlags::CLOEXEC | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR,
    )?);
    let result = (|| {
        work(&mut file)?;
        file.sync_all()?;
        fs::renameat(dir, tmp.as_str(), dir, name)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::unlinkat(dir, tmp.as_str(), AtFlags::empty());
    }
    result
}

impl Disk {
    /// Install once in an empty, dedicated directory, then verify its binding
    /// on each subsequent open. A second disk cannot reuse the same root.
    #[cfg(feature = "sqlite")]
    pub fn new(
        registry: Arc<SqliteRegistry>,
        root: &Path,
        disk: &str,
        suffix: &str,
    ) -> laravel::Result<Self> {
        Self::bound_new(RegistryHandle::Legacy(registry), root, disk, suffix)
    }
    pub(crate) fn bound_new(
        registry: RegistryHandle,
        root: &Path,
        disk: &str,
        suffix: &str,
    ) -> laravel::Result<Self> {
        registry.verifier()?.require_central()?;
        label(disk)?;
        label(suffix)?;
        if !root.is_absolute() || root.canonicalize()? != root {
            return Err(denied());
        }
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
        let root = File::from(fs::open(root, flags, Mode::empty())?);
        let binding = format!("{}:{disk}:{suffix}", registry.store_id());
        let marker = ".tenancy";
        if fs::Dir::read_from(&root)?
            .all(|e| e.is_ok_and(|e| matches!(e.file_name().to_bytes(), b"." | b"..")))
        {
            let mut file = File::from(fs::openat(
                &root,
                marker,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?);
            file.write_all(binding.as_bytes())?;
            file.sync_all()?;
        }
        let mut contents = String::new();
        open(&root, marker)?
            .take(512)
            .read_to_string(&mut contents)?;
        if contents != binding {
            return Err(denied());
        }
        let root = child(&root, suffix)?;
        Ok(Self {
            registry,
            root,
            binding,
        })
    }

    pub(super) fn binding(&self, registry: &RegistryHandle) -> laravel::Result<&str> {
        if !registry.same(&self.registry) {
            return Err(denied());
        }
        Ok(&self.binding)
    }

    async fn with_dir<T>(
        &self,
        work: impl FnOnce(&File) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        scoped(&self.registry, async |rev| {
            let mut dir = self.root.try_clone()?;
            for segment in rev.tenant_id().canonical_bytes().chunks(80) {
                dir = child(&dir, &hex(segment))?;
            }
            work(&child(&dir, "objects")?)
        })
        .await
    }
    /// Accept the same owned or borrowed inputs as Laravel storage.
    pub async fn put_contents(
        &self,
        name: &str,
        contents: impl laravel::storage::Contents,
    ) -> laravel::Result<()> {
        self.put(name, contents.into_bytes().as_ref()).await
    }

    /// Store a validated Laravel upload under an application-selected name.
    /// Never follow a client filename or publish a truncated replacement.
    pub async fn put_file_as(
        &self,
        name: &str,
        upload: &laravel::http::UploadedFile,
        limit: u64,
    ) -> laravel::Result<()> {
        filename(name)?;
        if upload.size() > limit {
            return Err(denied());
        }
        self.with_dir(|dir| {
            write_atomic(dir, name, |file| {
                let mut input = File::open(upload.path())?.take(upload.size().saturating_add(1));
                if std::io::copy(&mut input, file)? != upload.size() {
                    return Err(denied());
                }
                Ok(())
            })
        })
        .await
    }

    /// Read inside the pinned directory while the operation lease is live.
    pub async fn get_with_limit(
        &self,
        name: &str,
        limit: u64,
    ) -> laravel::Result<laravel::storage::Bytes> {
        filename(name)?;
        self.with_dir(|dir| {
            let mut bytes = Vec::new();
            let count = open(dir, name)?
                .take(limit.saturating_add(1))
                .read_to_end(&mut bytes)?;
            if count as u64 > limit {
                return Err(denied());
            }
            Ok(bytes.into())
        })
        .await
    }

    pub async fn put(&self, name: &str, mut input: impl Read) -> laravel::Result<()> {
        filename(name)?;
        self.with_dir(|dir| {
            write_atomic(dir, name, |file| {
                std::io::copy(&mut input, file)?;
                Ok(())
            })
        })
        .await
    }
    pub async fn stream(&self, name: &str, mut out: impl Write) -> laravel::Result<u64> {
        filename(name)?;
        self.with_dir(|dir| Ok(std::io::copy(&mut open(dir, name)?, &mut out)?))
            .await
    }
    pub async fn delete(&self, name: &str) -> laravel::Result<()> {
        filename(name)?;
        self.with_dir(|dir| {
            open(dir, name)?;
            fs::unlinkat(dir, name, AtFlags::empty())?;
            Ok(())
        })
        .await
    }
    pub async fn copy(&self, from: &str, to: &str) -> laravel::Result<()> {
        filename(from)?;
        filename(to)?;
        self.with_dir(|dir| {
            write_atomic(dir, to, |file| {
                std::io::copy(&mut open(dir, from)?, file)?;
                Ok(())
            })
        })
        .await
    }
    pub async fn rename(&self, from: &str, to: &str) -> laravel::Result<()> {
        filename(from)?;
        filename(to)?;
        self.with_dir(|dir| {
            open(dir, from)?;
            if fs::statat(dir, to, AtFlags::SYMLINK_NOFOLLOW).is_ok() {
                open(dir, to)?;
            }
            fs::renameat(dir, from, dir, to)?;
            Ok(())
        })
        .await
    }
    pub async fn list(&self) -> laravel::Result<Vec<String>> {
        self.with_dir(|dir| {
            let mut names = Vec::new();
            for entry in fs::Dir::read_from(dir)? {
                let entry = entry?;
                let name = entry.file_name().to_str()?;
                if name.starts_with('.') {
                    continue;
                }
                filename(name)?;
                open(dir, name)?;
                names.push(name.to_owned());
            }
            names.sort();
            Ok(names)
        })
        .await
    }
}

fn child(parent: &File, name: &str) -> laravel::Result<File> {
    match fs::mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => (),
        Err(e) => return Err(e.into()),
    }
    Ok(File::from(fs::openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW,
        Mode::empty(),
    )?))
}
