use super::*;
use sha2::{Digest, Sha256};

fn segments(id: &TenantId) -> Vec<String> {
    id.canonical_bytes().chunks(80).map(hex).collect()
}

fn directory(parent: &File, name: &str) -> laravel::Result<Option<File>> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    match fs::openat(parent, name, flags, Mode::empty()) {
        Ok(fd) => Ok(Some(File::from(fd))),
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

impl Disk {
    pub(crate) fn placement(&self, registry: &Arc<SqliteRegistry>) -> laravel::Result<String> {
        if !self
            .registry
            .same(&RegistryHandle::Legacy(registry.clone()))
        {
            return Err(denied());
        }
        let m = self.root.metadata()?;
        Ok(format!("{}:{}", m.dev(), m.ino()))
    }

    fn owner(&self, id: &TenantId) -> String {
        format!(
            "{}:{}",
            self.registry.store_id(),
            hex(&id.canonical_bytes())
        )
    }

    fn verify_marker(&self, dir: &File, name: &str, id: &TenantId) -> laravel::Result<()> {
        let mut owner = String::new();
        open(dir, name)?.take(2048).read_to_string(&mut owner)?;
        if owner != self.owner(id) {
            return Err(denied());
        }
        Ok(())
    }

    pub(crate) fn prepare_slot(&self, id: &TenantId) -> laravel::Result<()> {
        let mut dir = self.root.try_clone()?;
        for segment in segments(id) {
            dir = child(&dir, &segment)?;
        }
        if fs::Dir::read_from(&dir)?
            .all(|e| e.is_ok_and(|e| matches!(e.file_name().to_bytes(), b"." | b"..")))
        {
            write_atomic(&dir, ".owner", |file| {
                Ok(file.write_all(self.owner(id).as_bytes())?)
            })?;
        }
        self.verify_marker(&dir, ".owner", id)?;
        child(&dir, "objects")?;
        Ok(())
    }

    pub(crate) fn check_slot(&self, id: &TenantId) -> laravel::Result<()> {
        let mut dir = self.root.try_clone()?;
        for segment in segments(id) {
            dir = directory(&dir, &segment)?.ok_or_else(denied)?;
        }
        self.verify_marker(&dir, ".owner", id)?;
        directory(&dir, "objects")?.ok_or_else(denied)?;
        Ok(())
    }

    pub(crate) fn link_present(&self, id: &TenantId) -> laravel::Result<bool> {
        let Some(links) = directory(&self.root, "links")? else {
            return Ok(false);
        };
        let (name, target) = link_paths(id);
        let present = match fs::readlinkat(&links, name.as_str(), Vec::new()) {
            Ok(path) if path.as_bytes() == target.as_bytes() => true,
            Ok(_) => return Err(denied()),
            Err(rustix::io::Errno::NOENT) => false,
            Err(e) => return Err(e.into()),
        };
        // A previous mutation may have stopped before syncing the directory.
        links.sync_all()?;
        self.root.sync_all()?;
        Ok(present)
    }

    pub(crate) fn set_link(&self, id: &TenantId, on: bool) -> laravel::Result<()> {
        if on {
            self.check_slot(id)?;
        }
        let present = self.link_present(id)?;
        if on != present {
            let links = child(&self.root, "links")?;
            let (name, target) = link_paths(id);
            if on {
                fs::symlinkat(target.as_str(), &links, name.as_str())?;
            } else {
                fs::unlinkat(&links, name.as_str(), AtFlags::empty())?;
            }
            links.sync_all()?;
            self.root.sync_all()?;
        }
        Ok(())
    }

    pub(crate) fn delete_slot(&self, id: &TenantId) -> laravel::Result<()> {
        let mut path = segments(id);
        let leaf = path.pop().ok_or_else(denied)?;
        let mut parent = self.root.try_clone()?;
        for segment in path {
            let Some(dir) = directory(&parent, &segment)? else {
                return Ok(());
            };
            parent = dir;
        }
        let receipt = format!(".purge-{leaf}");
        match fs::statat(&parent, receipt.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => return self.finish_slot_removal(&parent, &leaf, &receipt, id),
            Err(rustix::io::Errno::NOENT) => (),
            Err(err) => return Err(err.into()),
        }
        let Some(dir) = directory(&parent, &leaf)? else {
            return Ok(());
        };
        self.verify_marker(&dir, ".owner", id)?;
        if let Some(objects) = directory(&dir, "objects")? {
            for entry in fs::Dir::read_from(&objects)? {
                let entry = entry?;
                let name = entry.file_name().to_str()?;
                if matches!(name, "." | "..") {
                    continue;
                }
                filename(name)?;
                open(&objects, name)?;
                fs::unlinkat(&objects, name, AtFlags::empty())?;
            }
            fs::unlinkat(&dir, "objects", AtFlags::REMOVEDIR)?;
        }
        if !fs::Dir::read_from(&dir)?
            .all(|e| e.is_ok_and(|e| matches!(e.file_name().to_bytes(), b"." | b".." | b".owner")))
        {
            return Err(denied());
        }
        // Move the ownership proof out before removing the now empty leaf.
        // A retry uses this proof to finish only the empty directory removal.
        fs::renameat(&dir, ".owner", &parent, receipt.as_str())?;
        dir.sync_all()?;
        self.finish_slot_removal(&parent, &leaf, &receipt, id)
    }

    fn finish_slot_removal(
        &self,
        parent: &File,
        leaf: &str,
        receipt: &str,
        id: &TenantId,
    ) -> laravel::Result<()> {
        self.verify_marker(parent, receipt, id)?;
        parent.sync_all()?;
        match fs::unlinkat(parent, leaf, AtFlags::REMOVEDIR) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => (),
            Err(err) => return Err(err.into()),
        }
        parent.sync_all()?;
        fs::unlinkat(parent, receipt, AtFlags::empty())?;
        parent.sync_all()?;
        Ok(())
    }
}

fn link_paths(id: &TenantId) -> (String, String) {
    (
        hex(&Sha256::digest(id.canonical_bytes())),
        format!("../{}/objects", segments(id).join("/")),
    )
}
