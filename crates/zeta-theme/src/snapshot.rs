use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use zeta_types::ThemeConfig;

use super::{
    Assets, MAX_EXPANDED, MAX_MANIFEST, ThemeDocument, base_fields, images, validate_config,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Revision {
    pub version: u32,
    pub id: String,
    pub rev: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    pub doc: ThemeDocument,
    pub files: BTreeMap<String, Vec<u8>>,
}

impl ThemeDocument {
    pub(super) fn manifest(&self, files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>> {
        self.validate()?;
        let manifest = serde_json::to_vec(self)?;
        ensure!(manifest.len() <= MAX_MANIFEST, "主题清单不可超过 128 KiB");
        let paths = self.asset_paths();
        let mut remaining = MAX_EXPANDED - manifest.len();
        for path in &paths {
            let bytes = files
                .get(*path)
                .with_context(|| format!("缺少图片 {path}"))?;
            remaining = remaining
                .checked_sub(bytes.len())
                .context("主题文件总大小不可超过 24 MiB")?;
        }
        ensure!(paths.len() == files.len(), "主题包含未使用的文件");
        Ok(manifest)
    }
}

impl Bundle {
    pub fn snapshot(&self) -> Result<Snapshot> {
        self.doc.manifest(&self.files)?;
        let mut assets = Assets::new();
        let mut remaining = images::MAX_RGBA;
        for (name, bytes) in &self.files {
            let image = images::decode_png(bytes, &mut remaining)
                .with_context(|| format!("无法读取图片 {name}"))?;
            assets.insert(name.clone(), image);
        }
        Ok(Snapshot {
            doc: self.doc.clone(),
            assets,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub doc: ThemeDocument,
    pub assets: Assets,
}

impl Snapshot {
    pub fn load(path: &Path) -> Result<Self> {
        let (base, reference) = read_active(path)?;
        let Some(reference) = reference else {
            return Ok(Self::legacy(base));
        };
        // A newer save only changes "current". The selected revision stays
        // active until an explicit apply replaces the outer TOML file.
        let bundle = read_revision(
            &path.with_file_name("themes"),
            &reference.id,
            &reference.rev,
        )?;
        let mut snapshot = bundle.snapshot()?;
        snapshot.doc.base = base;
        Ok(snapshot)
    }

    /// A safe first-start fallback when the referenced library is unavailable.
    /// Hot reloaders should keep their previous valid snapshot instead.
    pub fn load_base(path: &Path) -> Result<Self> {
        Ok(Self::legacy(read_base(path)?.0))
    }

    fn legacy(base: ThemeConfig) -> Self {
        Self {
            doc: ThemeDocument::legacy(base),
            assets: Assets::new(),
        }
    }
}

pub(super) fn parse_toml(bytes: &[u8]) -> Result<(ThemeConfig, toml::Table)> {
    let raw = std::str::from_utf8(bytes)?;
    let table: toml::Table = toml::from_str(raw)?;
    let known = base_fields()?;
    ensure!(
        table.keys().any(|key| known.contains_key(key)),
        "文件中没有 Zeta 主题字段"
    );
    let base = ThemeConfig::from_toml_str(raw)?;
    validate_config(&base)?;
    Ok((base, table))
}

fn read_base(path: &Path) -> Result<(ThemeConfig, toml::Table)> {
    if let Err(e) = fs::symlink_metadata(path)
        && e.kind() == ErrorKind::NotFound
    {
        return Ok((ThemeConfig::default(), toml::Table::new()));
    }
    parse_toml(&read_file(path, MAX_MANIFEST)?)
}

pub(super) fn read_active(path: &Path) -> Result<(ThemeConfig, Option<Revision>)> {
    let (base, mut table) = read_base(path)?;
    let Some(value) = table.remove("zeta_theme") else {
        return Ok((base, None));
    };
    let reference: Revision = value.try_into()?;
    ensure!(
        reference.version == 1,
        "不支持的活动主题版本 {}",
        reference.version
    );
    validate_id(&reference.id)?;
    validate_id(&reference.rev)?;
    Ok((base, Some(reference)))
}

pub(super) fn validate_id(id: &str) -> Result<()> {
    ensure!(
        id.len() == 32
            && id
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
        "无效的本地主题 ID 或版本号"
    );
    Ok(())
}

pub(super) fn checked_dir(path: &Path) -> Result<()> {
    ensure!(
        fs::symlink_metadata(path)?.is_dir(),
        "无效的主题目录 {}",
        path.display()
    );
    Ok(())
}

pub(super) fn theme_dir(root: &Path, id: &str) -> Result<PathBuf> {
    validate_id(id)?;
    checked_dir(root)?;
    let dir = root.join(id);
    checked_dir(&dir)?;
    Ok(dir)
}

pub(super) fn read_manifest(
    root: &Path,
    id: &str,
    rev: &str,
) -> Result<(PathBuf, ThemeDocument, usize)> {
    validate_id(rev)?;
    let dir = theme_dir(root, id)?.join(rev);
    checked_dir(&dir)?;
    let bytes = read_file(&dir.join("theme.json"), MAX_MANIFEST)?;
    let doc: ThemeDocument = serde_json::from_slice(&bytes)?;
    doc.validate()?;
    Ok((dir, doc, bytes.len()))
}

pub(super) fn read_revision(root: &Path, id: &str, rev: &str) -> Result<Bundle> {
    let (dir, doc, manifest_len) = read_manifest(root, id, rev)?;
    let mut files = BTreeMap::new();
    let mut remaining = MAX_EXPANDED - manifest_len;
    if !doc.portraits.is_empty() {
        checked_dir(&dir.join("assets"))?;
        for path in doc.asset_paths() {
            let bytes = read_file(&dir.join(path), remaining)?;
            remaining -= bytes.len();
            files.insert(path.to_owned(), bytes);
        }
    }
    Ok(Bundle { doc, files })
}

pub(super) fn read_file(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("无法读取 {}", path.display()))?;
    ensure!(
        metadata.is_file() && metadata.len() <= limit as u64,
        "文件无效或过大 {}",
        path.display()
    );
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "文件过大 {}", path.display());
    Ok(bytes)
}
