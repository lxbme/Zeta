use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};

use anyhow::{Context, Result, ensure};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::{
    MAX_EXPANDED, MAX_LAYERS, MAX_MANIFEST, MAX_PACKAGE, ThemeDocument, images,
    snapshot::{Bundle, parse_toml},
};

impl Bundle {
    pub fn import(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_PACKAGE, "主题包不可超过 16 MiB");
        if !bytes.starts_with(b"PK\x03\x04") {
            ensure!(bytes.len() <= MAX_MANIFEST, "旧版主题不可超过 128 KiB");
            // An external TOML can never refer to a local library revision.
            let (base, _) = parse_toml(bytes)?;
            let bundle = Self {
                doc: ThemeDocument::legacy(base),
                files: BTreeMap::new(),
            };
            bundle.doc.manifest(&bundle.files)?;
            return Ok(bundle);
        }

        let mut archive = open_archive(bytes)?;
        let manifest = read_entry(&mut archive, bytes, "theme.json", MAX_MANIFEST)?;
        let doc: ThemeDocument = serde_json::from_slice(&manifest)?;
        doc.validate()?;
        let paths = doc.asset_paths();
        let mut remaining = MAX_EXPANDED - manifest.len();
        let mut rgba = images::MAX_RGBA;
        let mut files = BTreeMap::new();
        // Only request validated names from the manifest. Never extract paths
        // supplied by a ZIP entry to disk.
        for name in paths {
            let data = read_entry(&mut archive, bytes, name, remaining)?;
            remaining -= data.len();
            let image =
                images::decode_png(&data, &mut rgba).with_context(|| format!("图片无效 {name}"))?;
            files.insert(name.to_owned(), images::encode_png(&image)?);
        }
        ensure!(archive.len() == files.len() + 1, "主题包包含额外文件");
        let bundle = Self { doc, files };
        bundle.doc.manifest(&bundle.files)?;
        Ok(bundle)
    }

    /// Portable fallback for versions that only read the original theme.toml.
    /// Never include a machine-local library revision or a scene override.
    pub fn export_base(&self) -> Result<Vec<u8>> {
        self.doc.validate()?;
        let bytes = toml::to_string_pretty(&self.doc.base)?.into_bytes();
        ensure!(bytes.len() <= MAX_MANIFEST, "旧版主题不可超过 128 KiB");
        Ok(bytes)
    }

    pub fn export(&self) -> Result<Vec<u8>> {
        let snapshot = self.snapshot()?;
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let compressed = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(6));
        writer.start_file("theme.json", compressed)?;
        writer.write_all(&serde_json::to_vec(&self.doc)?)?;
        for (name, image) in snapshot.assets {
            writer.start_file(name, compressed)?;
            writer.write_all(&images::encode_png(&image)?)?;
        }
        let package = writer.finish()?.into_inner();
        ensure!(package.len() <= MAX_PACKAGE, "主题包不可超过 16 MiB");
        Ok(package)
    }
}

fn open_archive(bytes: &[u8]) -> Result<ZipArchive<Cursor<&[u8]>>> {
    // zip 2 indexes entries by name and silently coalesces duplicates. Check
    // the ZIP32 end record before indexing, then compare its original count.
    let tail = &bytes[bytes.len().saturating_sub(22 + u16::MAX as usize)..];
    let offset = tail
        .windows(22)
        .rposition(|w| w.starts_with(b"PK\x05\x06"))
        .context("ZIP 目录不完整")?;
    let end = &tail[offset..];
    let count = u16::from_le_bytes([end[10], end[11]]) as usize;
    let comment = u16::from_le_bytes([end[20], end[21]]) as usize;
    let directory_size = u32::from_le_bytes(end[12..16].try_into()?) as usize;
    let directory_start = u32::from_le_bytes(end[16..20].try_into()?) as usize;
    ensure!(
        end.len() == 22 + comment
            && end[4..8] == [0; 4]
            && end[8..10] == end[10..12]
            && (1..=MAX_LAYERS + 1).contains(&count)
            && directory_start.checked_add(directory_size) == Some(bytes.len() - end.len()),
        "ZIP 格式或文件数无效"
    );
    let archive = ZipArchive::new(Cursor::new(bytes))?;
    ensure!(
        archive.offset() == 0 && archive.len() == count && archive.comment().len() == comment,
        "ZIP 包含重复文件或目录无效"
    );
    Ok(archive)
}

fn read_entry(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    bytes: &[u8],
    name: &str,
    limit: usize,
) -> Result<Vec<u8>> {
    let file = archive
        .by_name(name)
        .with_context(|| format!("无法读取 {name}"))?;
    ensure!(
        file.is_file() && file.name_raw() == name.as_bytes(),
        "无效的文件或链接 {name}"
    );
    // Do not allow a local header to alias a different central directory name.
    let local = bytes
        .get(usize::try_from(file.header_start())?..)
        .context("ZIP 文件头无效")?;
    ensure!(
        local.len() >= 30
            && usize::from(u16::from_le_bytes([local[26], local[27]])) == name.len()
            && local[30..].starts_with(name.as_bytes()),
        "ZIP 文件名不一致 {name}"
    );
    let size = usize::try_from(file.size())?;
    ensure!(size <= limit, "文件超过主题容量限制 {name}");
    let mut data = Vec::with_capacity(size + 1);
    file.take(size as u64 + 1).read_to_end(&mut data)?;
    ensure!(data.len() == size, "文件长度无效 {name}");
    Ok(data)
}
