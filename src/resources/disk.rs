//! Private local disks. Trusted bootstrap owns the root and its ancestors.
//! Tenant input is a single portable object name, never a path.
use super::*;
mod lifecycle;
use rustix::fs::{self, AtFlags, Mode, OFlags};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

pub struct Disk {
    registry: Arc<SqliteRegistry>,
    root: File,
}

fn filename(name: &str) -> laravel::Result<()> {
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
    pub fn new(
        registry: Arc<SqliteRegistry>,
        root: &Path,
        disk: &str,
        suffix: &str,
    ) -> laravel::Result<Self> {
        registry.verifier().require_central()?;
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
        Ok(Self { registry, root })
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
