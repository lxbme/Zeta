//! Desktop-only management and import/export. Runtime consumers read snapshots
//! without bringing in archive, JPEG or WebP support.
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use uuid::Uuid;

pub use super::images::normalize_image;
pub use super::snapshot::Bundle;
use super::{
    Snapshot,
    snapshot::{self, Revision},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub rev: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct Library {
    active_path: PathBuf,
    root: PathBuf,
}

impl Library {
    pub fn new(active_path: PathBuf) -> Self {
        Self {
            root: active_path.with_file_name("themes"),
            active_path,
        }
    }

    pub fn list(&self) -> Result<Vec<Entry>> {
        if !self.root.try_exists()? {
            return Ok(Vec::new());
        }
        snapshot::checked_dir(&self.root)?;
        let mut entries = Vec::new();
        for item in fs::read_dir(&self.root)? {
            let Ok(id) = item?.file_name().into_string() else {
                continue;
            };
            // Ignore staging directories and keep unrelated themes accessible
            // if one revision has become unreadable outside the editor.
            if let Ok(rev) = self.current(&id)
                && let Ok((_, doc, _)) = snapshot::read_manifest(&self.root, &id, &rev)
            {
                entries.push(Entry {
                    id,
                    rev,
                    name: doc.name,
                });
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(entries)
    }

    pub fn active(&self) -> Result<Option<Entry>> {
        let Some(Revision { id, rev, .. }) = snapshot::read_active(&self.active_path)?.1 else {
            return Ok(None);
        };
        let selected = self.snapshot(&id, &rev)?;
        Ok(Some(Entry {
            id,
            rev,
            name: selected.doc.name,
        }))
    }

    pub fn read(&self, id: &str, rev: &str) -> Result<Bundle> {
        let bundle = snapshot::read_revision(&self.root, id, rev)?;
        bundle.snapshot()?;
        Ok(bundle)
    }

    /// Read a gallery preview directly, without decoding the image bytes twice.
    pub fn snapshot(&self, id: &str, rev: &str) -> Result<Snapshot> {
        snapshot::read_revision(&self.root, id, rev)?.snapshot()
    }

    pub fn save(&self, previous: Option<&Entry>, bundle: &Bundle) -> Result<Entry> {
        let mut doc = bundle.snapshot()?.doc;
        let _lock = self.lock()?;
        let id = if let Some(entry) = previous {
            self.check_current(entry)?;
            entry.id.clone()
        } else {
            new_id()
        };
        if previous.is_none_or(|entry| entry.name != doc.name) {
            let entries = self.list()?;
            let mut suffix = 2;
            while entries
                .iter()
                .any(|entry| entry.id != id && entry.name == doc.name)
            {
                doc.name = format!("{} {suffix}", bundle.doc.name);
                suffix += 1;
            }
        }
        let rev = new_id();
        let manifest = doc.manifest(&bundle.files)?;
        let staging = tempfile::tempdir_in(&self.root)?;
        let folder = staging.path().join(&rev);
        fs::create_dir(&folder)?;
        write_file(&folder.join("theme.json"), &manifest)?;
        if !bundle.files.is_empty() {
            fs::create_dir(folder.join("assets"))?;
            for (name, bytes) in &bundle.files {
                write_file(&folder.join(name), bytes)?;
            }
        }
        let dest = self.root.join(&id);
        if previous.is_some() {
            // Publish immutable files first, then atomically change the head.
            // The active TOML can still reference any earlier revision.
            let target = dest.join(&rev);
            fs::rename(&folder, &target)?;
            if let Err(error) = publish(&dest.join("current"), rev.as_bytes(), |_| Ok(())) {
                let _ = fs::remove_dir_all(target);
                return Err(error);
            }
        } else {
            write_file(&staging.path().join("current"), rev.as_bytes())?;
            fs::rename(staging.path(), dest)?;
            let _ = staging.keep();
        }
        Ok(Entry {
            id,
            rev,
            name: doc.name,
        })
    }

    pub fn apply(&self, entry: &Entry) -> Result<()> {
        let _lock = self.lock()?;
        self.check_current(entry)?;
        let (_, doc, _) = snapshot::read_manifest(&self.root, &entry.id, &entry.rev)?;
        let reference = Revision {
            version: 1,
            id: entry.id.clone(),
            rev: entry.rev.clone(),
        };
        let mut body = toml::to_string_pretty(&doc.base)?;
        body.push_str("\n[zeta_theme]\n");
        body.push_str(&toml::to_string(&reference)?);
        publish(&self.active_path, body.as_bytes(), |path| {
            Snapshot::load(path)?;
            Ok(())
        })
    }

    pub fn delete(&self, entry: &Entry) -> Result<()> {
        let _lock = self.lock()?;
        self.check_current(entry)?;
        let (_, active) = snapshot::read_active(&self.active_path)?;
        ensure!(
            active.is_none_or(|r| r.id != entry.id),
            "请先切换到其他主题再删除"
        );
        let dir = snapshot::theme_dir(&self.root, &entry.id)?;
        let trash = tempfile::tempdir_in(&self.root)?;
        fs::rename(dir, trash.path().join("removed"))?;
        trash.close()?;
        Ok(())
    }

    fn current(&self, id: &str) -> Result<String> {
        let dir = snapshot::theme_dir(&self.root, id)?;
        let rev = String::from_utf8(snapshot::read_file(&dir.join("current"), 32)?)?;
        snapshot::validate_id(&rev)?;
        Ok(rev)
    }

    fn check_current(&self, entry: &Entry) -> Result<()> {
        ensure!(
            self.current(&entry.id)? == entry.rev,
            "主题已在其他窗口更改，请重新加载或另存为副本"
        );
        Ok(())
    }

    // A single OS file lock covers comparison and publication across editor
    // processes. Closing the handle releases it, including after a crash.
    fn lock(&self) -> Result<File> {
        fs::create_dir_all(&self.root)?;
        snapshot::checked_dir(&self.root)?;
        let path = self.root.join(".lock");
        match fs::symlink_metadata(&path) {
            Ok(meta) => ensure!(meta.is_file(), "无效的主题库锁文件"),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.lock()?;
        Ok(file)
    }
}

fn new_id() -> String {
    Uuid::new_v4().simple().to_string()
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn publish(path: &Path, bytes: &[u8], check: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let mut temp = NamedTempFile::new_in(path.parent().context("主题目录不存在")?)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    check(temp.path())?;
    temp.persist(path)?;
    Ok(())
}
