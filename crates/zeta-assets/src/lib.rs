//! Managed downloads shared by the Control Center and CLI. Engine activation
//! stays with the caller, which owns the process-global librime instance.
mod dictionary;
#[cfg(any(windows, test))]
mod windows_runtime;
pub use dictionary::{ActiveRime, PreparedRime};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;
use zeta_protocol::{AssetInstallKind, AssetStatusDto, AssetTaskProgressDto, RuntimeBackend};
use zeta_types::{
    DownloadMirror, ZetaConfig,
    config::default_rime_ice_dir,
    models::{default_llama_runtime_dir, find_llama_server_bin},
};

const LLAMA_CPP_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/ggml-org/llama.cpp/releases/latest";
const LLAMA_CPP_RELEASE_BY_TAG_API: &str =
    "https://api.github.com/repos/ggml-org/llama.cpp/releases/tags";
const LLAMA_CPP_RELEASES_LIST_API: &str =
    "https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=20";

struct RuntimeArchive {
    name: String,
    url: String,
    sha256: Option<String>,
}

impl RuntimeArchive {
    fn selected<'a>(
        (name, url): (String, String),
        assets: impl IntoIterator<Item = &'a serde_json::Value>,
    ) -> Self {
        let sha256 = assets
            .into_iter()
            .find(|a| a["browser_download_url"] == url && a["name"] == name)
            .and_then(|a| a["digest"].as_str())
            .and_then(|s| s.strip_prefix("sha256:"))
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_ascii_lowercase);
        Self { name, url, sha256 }
    }
}

pub struct ManagedAssetInstaller {
    http: reqwest::Client,
    task: Mutex<Option<AssetTaskProgressDto>>,
}

impl ManagedAssetInstaller {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .user_agent(format!("zeta-ime/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            task: Mutex::new(None),
        }
    }

    pub async fn status(
        &self,
        cfg: &ZetaConfig,
        active_pinyin_engine: &str,
        active: Option<&ActiveRime>,
    ) -> AssetStatusDto {
        let rime_shared = active.map_or(&cfg.general.rime_shared_data_dir, |a| &a.shared);
        let schema = active.map_or(&cfg.general.rime_schema, |a| &a.schema);
        let rime_ice_installed = active.is_some() && schema == "rime_ice";
        let rime_ice_dir = if rime_ice_installed {
            rime_shared.clone()
        } else {
            default_rime_ice_dir()
        };
        let wanxiang_gram_installed = active.is_some_and(|a| a.wanxiang);
        let wanxiang_gram_path = active
            .and_then(|a| a.grammar_file())
            .unwrap_or_else(|| rime_ice_dir.join(dictionary::GRAM))
            .display()
            .to_string();

        let llama_bin = find_llama_server_bin(&cfg.llm.managed_local);
        let active_task = self.task.lock().await.clone();

        AssetStatusDto {
            rime_shared_dir: rime_shared.display().to_string(),
            rime_schema: schema.clone(),
            rime_schema_ready: active.is_some(),
            rime_ice_installed,
            rime_ice_dir: rime_ice_dir.display().to_string(),
            wanxiang_gram_installed,
            wanxiang_gram_path,
            llama_runtime_installed: llama_bin.is_some(),
            llama_runtime_path: llama_bin.map(|p| p.display().to_string()),
            llama_runtime_dir: default_llama_runtime_dir().display().to_string(),
            active_pinyin_engine: active_pinyin_engine.to_string(),
            active_task,
        }
    }

    async fn claim_task(&self, kind: AssetInstallKind, message: String) -> Result<()> {
        let mut guard = self.task.lock().await;
        if let Some(ref cur) = *guard {
            if !matches!(cur.stage.as_str(), "completed" | "failed") {
                bail!("another asset task is already running ({:?})", cur.kind);
            }
        }
        *guard = Some(AssetTaskProgressDto {
            kind,
            stage: "resolving".into(),
            message,
            downloaded_bytes: 0,
            total_bytes: 0,
            error: None,
        });
        Ok(())
    }

    async fn update_task(
        &self,
        stage: &str,
        message: impl Into<String>,
        downloaded: u64,
        total: u64,
        error: Option<String>,
    ) {
        let mut guard = self.task.lock().await;
        if let Some(ref mut t) = *guard {
            let new_stage = t.stage != stage || downloaded == 0;
            t.stage = stage.to_string();
            t.message = message.into();
            t.downloaded_bytes = downloaded;
            if total > 0 || new_stage || stage == "completed" {
                t.total_bytes = total;
            }
            t.error = error;
        }
    }

    pub async fn start_llama_runtime_install(
        self: &Arc<Self>,
        backend: RuntimeBackend,
        installed: impl Future<Output = ()> + Send + 'static,
    ) -> Result<String> {
        self.claim_task(
            AssetInstallKind::LlamaRuntime,
            "正在查询 llama.cpp 最新预编译版本...".into(),
        )
        .await?;

        let runtime_dir = default_llama_runtime_dir();
        let detail = runtime_dir.display().to_string();
        let me = self.clone();
        tokio::spawn(async move {
            match me.run_llama_runtime_install(backend, &runtime_dir).await {
                Ok(asset) => {
                    installed.await;
                    me.update_task(
                        "completed",
                        format!("llama-server ({asset}) 已安装就绪"),
                        1,
                        1,
                        None,
                    )
                    .await;
                }
                Err(e) => {
                    let err = format!("{e:#}");
                    tracing::warn!(error = %err, "llama.cpp runtime install failed");
                    me.update_task("failed", "llama-server 运行时安装失败", 0, 0, Some(err))
                        .await;
                }
            }
        });
        Ok(detail)
    }

    async fn run_llama_runtime_install(
        &self,
        backend: RuntimeBackend,
        runtime_dir: &Path,
    ) -> Result<String> {
        let effective_backend = resolve_runtime_backend(backend);
        let RuntimeArchive {
            name: asset_name,
            url: download_url,
            sha256,
        } = self
            .resolve_llama_release_asset(
                std::env::consts::OS,
                std::env::consts::ARCH,
                effective_backend,
            )
            .await?;

        if cfg!(windows) && sha256.is_none() {
            bail!("GitHub 未提供 {asset_name} 的 SHA-256，无法验证运行时");
        }
        let parent = runtime_dir
            .parent()
            .context("missing runtime parent directory")?;
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("无法创建运行时目录 {}", parent.display()))?;
        let scratch = tempfile::Builder::new()
            .prefix(".install-")
            .tempdir_in(parent)
            .with_context(|| format!("无法写入运行时目录 {}", parent.display()))?;
        let archive_path = scratch.path().join("llama.archive.part");
        let urls = [
            download_url.clone(),
            format!("https://ghfast.top/{download_url}"),
        ];
        let url_refs: Vec<&str> = urls.iter().map(|s| s.as_str()).collect();
        self.download_with_fallback(
            &url_refs,
            &archive_path,
            &format!("正在下载 {asset_name}..."),
            sha256.as_deref(),
        )
        .await?;

        self.update_task(
            "extracting",
            format!("正在解压 {asset_name}（含动态库）..."),
            0,
            0,
            None,
        )
        .await;

        let staging_dir = scratch.path().join("llama");
        let archive_clone = archive_path.clone();
        let staging_clone = staging_dir.clone();
        let is_zip = asset_name.ends_with(".zip");
        tokio::task::spawn_blocking(move || {
            if is_zip {
                extract_zip_strip_root(&archive_clone, &staging_clone)
            } else {
                extract_targz_strip_root(&archive_clone, &staging_clone)
            }
        })
        .await
        .context("join runtime extract task")??;
        let _ = tokio::fs::remove_file(&archive_path).await;

        // Locate llama-server inside extracted tree (handles nested `build/bin/` layouts too).
        let exe_name = if cfg!(windows) {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        let bin_parent = find_file_recursive(&staging_dir, exe_name)
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .with_context(|| format!("extracted archive did not contain {exe_name}"))?;

        #[cfg(windows)]
        self.prepare_windows_runtime(&bin_parent, scratch.path())
            .await?;

        let backup_dir = runtime_dir.with_extension("old");
        let _ = tokio::fs::remove_dir_all(&backup_dir).await;
        if runtime_dir.exists() {
            tokio::fs::rename(runtime_dir, &backup_dir).await?;
        }
        if let Err(e) = tokio::fs::rename(&bin_parent, runtime_dir).await {
            if backup_dir.exists() {
                let _ = tokio::fs::rename(&backup_dir, runtime_dir).await;
            }
            return Err(e.into());
        }
        let _ = tokio::fs::remove_dir_all(&backup_dir).await;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let server_bin = runtime_dir.join(exe_name);
            if let Ok(meta) = std::fs::metadata(&server_bin) {
                let mut perms = meta.permissions();
                perms.set_mode(perms.mode() | 0o755);
                let _ = std::fs::set_permissions(&server_bin, perms);
            }
        }

        tracing::info!(dir = %runtime_dir.display(), asset = %asset_name, "installed prebuilt llama-server runtime");
        Ok(asset_name)
    }

    async fn download_with_fallback(
        &self,
        urls: &[&str],
        dest: &Path,
        label: &str,
        digest: Option<&str>,
    ) -> Result<()> {
        let mut last_err = None;
        for url in urls {
            match self.stream_download(url, dest, label, digest).await {
                Ok(()) => return Ok(()),
                Err(e) => {
                    tracing::debug!(url = %url, error = %e, "asset download attempt failed; trying next mirror");
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no download URLs configured")))
    }

    async fn stream_download(
        &self,
        url: &str,
        dest: &Path,
        label: &str,
        digest: Option<&str>,
    ) -> Result<()> {
        self.update_task("downloading", label, 0, 0, None).await;
        let mut resp = self.http.get(url).send().await?.error_for_status()?;
        let total = resp.content_length().unwrap_or(0);
        let mut file = tokio::fs::File::create(dest).await?;
        let mut downloaded: u64 = 0;

        let mut hash = digest.map(|_| Sha256::new());
        while let Some(chunk) = resp.chunk().await? {
            if let Some(hash) = &mut hash {
                hash.update(&chunk);
            }
            file.write_all(&chunk).await?;
            downloaded += chunk.len() as u64;
            self.update_task("downloading", label, downloaded, total, None)
                .await;
        }
        file.flush().await?;
        anyhow::ensure!(
            downloaded > 0 && (total == 0 || downloaded == total),
            "文件下载不完整，请重试"
        );
        if let (Some(hash), Some(expected)) = (hash, digest) {
            anyhow::ensure!(
                format!("{:x}", hash.finalize()) == expected,
                "文件校验失败，请更换下载源后重试"
            );
        }
        Ok(())
    }

    async fn resolve_llama_release_asset(
        &self,
        os: &str,
        arch: &str,
        backend: RuntimeBackend,
    ) -> Result<RuntimeArchive> {
        self.resolve_llama_release_asset_with_endpoints(
            LLAMA_CPP_LATEST_RELEASE_API,
            LLAMA_CPP_RELEASE_BY_TAG_API,
            LLAMA_CPP_RELEASES_LIST_API,
            os,
            arch,
            backend,
        )
        .await
    }

    async fn resolve_llama_release_asset_with_endpoints(
        &self,
        latest_url: &str,
        tag_api_base: &str,
        releases_list_url: &str,
        os: &str,
        arch: &str,
        backend: RuntimeBackend,
    ) -> Result<RuntimeArchive> {
        let mut latest_err: Option<anyhow::Error> = None;

        // 1. Try `/releases/latest` first:
        //    - If it directly attaches prebuilt binary archives, use them immediately.
        //    - Newer semver releases (e.g. `v1.2.0`) only attach `nightly-tag.txt` pointing to
        //      the corresponding `b<build>` release that hosts the actual prebuilt binaries.
        match self.fetch_json(latest_url).await {
            Ok(release) => {
                if let Some(assets) = release.get("assets").and_then(|v| v.as_array()) {
                    if let Some(hit) = select_llama_release_asset(assets, os, arch, backend) {
                        return Ok(RuntimeArchive::selected(hit, assets));
                    }

                    if let Some(tag_asset_url) = find_nightly_tag_asset_url(assets) {
                        match self.fetch_nightly_tag(&tag_asset_url).await {
                            Ok(tag) => {
                                let tagged_url =
                                    format!("{}/{}", tag_api_base.trim_end_matches('/'), tag);
                                match self.fetch_json(&tagged_url).await {
                                    Ok(tagged_release) => {
                                        if let Some(tagged_assets) =
                                            tagged_release.get("assets").and_then(|v| v.as_array())
                                            && let Some(hit) = select_llama_release_asset(
                                                tagged_assets,
                                                os,
                                                arch,
                                                backend,
                                            )
                                        {
                                            tracing::info!(
                                                latest_tag = release
                                                    .get("tag_name")
                                                    .and_then(|v| v.as_str())
                                                    .unwrap_or("latest"),
                                                resolved_tag = %tag,
                                                asset = %hit.0,
                                                "resolved llama.cpp prebuilt asset via nightly-tag.txt"
                                            );
                                            return Ok(RuntimeArchive::selected(
                                                hit,
                                                tagged_assets,
                                            ));
                                        }
                                    }
                                    Err(e) => {
                                        tracing::debug!(
                                            tag = %tag,
                                            error = %e,
                                            "failed to fetch llama.cpp release referenced by nightly-tag.txt; falling back to releases list"
                                        );
                                    }
                                }
                            }
                            Err(e) => {
                                tracing::debug!(
                                    url = %tag_asset_url,
                                    error = %e,
                                    "failed to read nightly-tag.txt; falling back to releases list"
                                );
                            }
                        }
                    }
                }
            }
            Err(e) => {
                tracing::debug!(
                    url = %latest_url,
                    error = %e,
                    "fetching llama.cpp latest release failed; falling back to releases list"
                );
                latest_err = Some(e);
            }
        }

        // 2. Fallback: scan recent non-draft releases (including `b<build>` prereleases)
        //    and select the newest release containing a matching prebuilt archive.
        let releases_json = match self.fetch_json(releases_list_url).await {
            Ok(v) => v,
            Err(list_err) => {
                if let Some(err) = latest_err {
                    return Err(err.context("fetching llama.cpp latest release metadata"));
                }
                return Err(list_err.context("fetching llama.cpp releases list"));
            }
        };

        let releases = releases_json
            .as_array()
            .context("GitHub releases list response was not an array")?;

        if let Some((tag, name, url)) =
            select_llama_asset_from_releases(releases, os, arch, backend)
        {
            tracing::info!(
                resolved_tag = %tag,
                asset = %name,
                "resolved llama.cpp prebuilt asset from recent releases list"
            );
            let assets = releases
                .iter()
                .filter_map(|r| r["assets"].as_array())
                .flatten();
            return Ok(RuntimeArchive::selected((name, url), assets));
        }

        bail!("no matching llama.cpp prebuilt asset found for {os}/{arch} ({backend:?})")
    }

    async fn fetch_json(&self, url: &str) -> Result<serde_json::Value> {
        self.http
            .get(url)
            .send()
            .await
            .with_context(|| format!("requesting {url}"))?
            .error_for_status()
            .with_context(|| format!("HTTP error from {url}"))?
            .json()
            .await
            .with_context(|| format!("parsing JSON from {url}"))
    }

    async fn fetch_nightly_tag(&self, tag_asset_url: &str) -> Result<String> {
        let mut urls = vec![tag_asset_url.to_string()];
        if tag_asset_url.starts_with("https://github.com/") {
            urls.push(format!("https://ghfast.top/{tag_asset_url}"));
        }
        let mut last_err = None;
        for url in &urls {
            match self.http.get(url).send().await {
                Ok(resp) => match resp.error_for_status() {
                    Ok(ok_resp) => match ok_resp.text().await {
                        Ok(body) => {
                            if let Some(tag) = parse_release_tag_text(&body) {
                                return Ok(tag);
                            }
                            last_err = Some(anyhow::anyhow!(
                                "invalid tag content in nightly-tag.txt from {url}"
                            ));
                        }
                        Err(e) => last_err = Some(e.into()),
                    },
                    Err(e) => last_err = Some(e.into()),
                },
                Err(e) => last_err = Some(e.into()),
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("failed to fetch nightly-tag.txt")))
    }
}

fn ordered_urls<'a>(urls: &'a [&'a str], mirror: DownloadMirror) -> Vec<&'a str> {
    match mirror {
        DownloadMirror::HfMirror => urls.iter().rev().copied().collect(),
        DownloadMirror::HuggingFace | DownloadMirror::Auto => urls.to_vec(),
    }
}

fn resolve_runtime_backend(backend: RuntimeBackend) -> RuntimeBackend {
    if backend != RuntimeBackend::Auto {
        return backend;
    }
    #[cfg(target_os = "linux")]
    {
        let has_vulkan = Path::new("/usr/lib/libvulkan.so.1").exists()
            || Path::new("/usr/lib64/libvulkan.so.1").exists()
            || Path::new("/usr/lib/x86_64-linux-gnu/libvulkan.so.1").exists();
        let has_drm = Path::new("/dev/dri/renderD128").exists();
        if has_vulkan && has_drm {
            return RuntimeBackend::Vulkan;
        }
        RuntimeBackend::Cpu
    }
    #[cfg(windows)]
    {
        RuntimeBackend::Vulkan
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        RuntimeBackend::Cpu
    }
}

/// Selects the best matching prebuilt `llama.cpp` release archive for `(os, arch, backend)`.
pub fn select_llama_release_asset(
    assets: &[serde_json::Value],
    os: &str,
    arch: &str,
    backend: RuntimeBackend,
) -> Option<(String, String)> {
    let entries: Vec<(String, String)> = assets
        .iter()
        .filter_map(|a| {
            let name = a.get("name")?.as_str()?.to_string();
            let url = a.get("browser_download_url")?.as_str()?.to_string();
            Some((name, url))
        })
        .collect();

    let patterns: Vec<&str> = match (os, arch, backend) {
        ("linux", "x86_64", RuntimeBackend::Vulkan) => {
            vec!["bin-ubuntu-vulkan-x64", "bin-ubuntu-x64"]
        }
        ("linux", "x86_64", _) => vec!["bin-ubuntu-x64", "bin-ubuntu-vulkan-x64"],
        ("linux", "aarch64", RuntimeBackend::Vulkan) => {
            vec!["bin-ubuntu-vulkan-arm64", "bin-ubuntu-arm64"]
        }
        ("linux", "aarch64", _) => vec!["bin-ubuntu-arm64", "bin-ubuntu-vulkan-arm64"],
        ("windows", "x86_64", RuntimeBackend::Vulkan) => {
            vec!["bin-win-vulkan-x64", "bin-win-cpu-x64"]
        }
        ("windows", "x86_64", _) => vec!["bin-win-cpu-x64", "bin-win-vulkan-x64"],
        ("windows", "aarch64", RuntimeBackend::Vulkan) => {
            vec!["bin-win-vulkan-arm64", "bin-win-cpu-arm64"]
        }
        ("windows", "aarch64", _) => vec!["bin-win-cpu-arm64", "bin-win-vulkan-arm64"],
        ("macos", "aarch64", _) => vec!["bin-macos-arm64"],
        ("macos", "x86_64", _) => vec!["bin-macos-x64"],
        _ => vec![],
    };

    for pat in patterns {
        if let Some((name, url)) = entries.iter().find(|(n, _)| {
            n.contains(pat)
                && (n.ends_with(".tar.gz") || n.ends_with(".zip"))
                && !n.contains("cudart")
        }) {
            return Some((name.clone(), url.clone()));
        }
    }
    None
}

fn find_nightly_tag_asset_url(assets: &[serde_json::Value]) -> Option<String> {
    assets.iter().find_map(|a| {
        let name = a.get("name")?.as_str()?;
        if name == "nightly-tag.txt" {
            a.get("browser_download_url")?
                .as_str()
                .map(ToString::to_string)
        } else {
            None
        }
    })
}

fn parse_release_tag_text(raw: &str) -> Option<String> {
    let tag = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    let valid = !tag.contains("..")
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if valid { Some(tag.to_string()) } else { None }
}

/// Scans a list of GitHub release objects (newest first), skipping drafts,
/// and returns `(tag_name, asset_name, browser_download_url)` for the first
/// release that provides a matching prebuilt archive.
pub fn select_llama_asset_from_releases(
    releases: &[serde_json::Value],
    os: &str,
    arch: &str,
    backend: RuntimeBackend,
) -> Option<(String, String, String)> {
    for release in releases {
        if release
            .get("draft")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            continue;
        }
        let Some(assets) = release.get("assets").and_then(|v| v.as_array()) else {
            continue;
        };
        if let Some((name, url)) = select_llama_release_asset(assets, os, arch, backend) {
            let tag = release
                .get("tag_name")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            return Some((tag, name, url));
        }
    }
    None
}

fn sanitize_rel_path(path: &Path, strip_first: bool) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    let mut skipped = !strip_first;
    for comp in path.components() {
        match comp {
            Component::Normal(p) => {
                if !skipped {
                    skipped = true;
                    continue;
                }
                out.push(p);
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn extract_zip_strip_root(archive_path: &Path, dest_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dest_dir)?;
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;

    // Only strip leading directory if every entry shares a single top-level folder.
    let mut first_root: Option<String> = None;
    let mut single_root = true;
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        if let Some(Component::Normal(top)) = Path::new(entry.name()).components().next() {
            let s = top.to_string_lossy().to_string();
            match &first_root {
                None => first_root = Some(s),
                Some(existing) if existing != &s => {
                    single_root = false;
                    break;
                }
                _ => {}
            }
        }
    }

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(rel) = sanitize_rel_path(Path::new(entry.name()), single_root) else {
            continue;
        };
        let target = dest_dir.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
        } else {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut out = std::fs::File::create(&target)?;
            std::io::copy(&mut entry, &mut out)?;
        }
    }
    Ok(())
}

fn extract_targz_strip_root(archive_path: &Path, dest_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dest_dir)?;
    let file = std::fs::File::open(archive_path)?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let raw_path = entry.path()?.into_owned();
        let Some(rel) = sanitize_rel_path(&raw_path, false) else {
            continue;
        };
        let target = dest_dir.join(rel);
        if entry.header().entry_type().is_dir() {
            std::fs::create_dir_all(&target)?;
        } else if entry.header().entry_type().is_file() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut out = std::fs::File::create(&target)?;
            std::io::copy(&mut entry, &mut out)?;
            #[cfg(unix)]
            if let Ok(mode) = entry.header().mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode));
            }
        } else if entry.header().entry_type().is_symlink() {
            #[cfg(unix)]
            if let Ok(Some(link_target)) = entry.link_name() {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let _ = std::fs::remove_file(&target);
                let _ = std::os::unix::fs::symlink(link_target, &target);
            }
        }
    }
    Ok(())
}

fn find_file_recursive(dir: &Path, filename: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.file_name().and_then(|n| n.to_str()) == Some(filename) {
            return Some(path);
        }
        if path.is_dir() {
            if let Some(found) = find_file_recursive(&path, filename) {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_http_server<F>(build_routes: F) -> (String, tokio::task::JoinHandle<()>)
    where
        F: FnOnce(&str) -> HashMap<String, (u16, String, String)>,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let routes = Arc::new(build_routes(&base));
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let routes = routes.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, content_type, body) = routes.get(path).cloned().unwrap_or((
                        404,
                        "application/json".to_string(),
                        r#"{"message":"Not Found"}"#.to_string(),
                    ));
                    let status_text = match status {
                        200 => "OK",
                        404 => "Not Found",
                        _ => "Error",
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} {status_text}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (base, handle)
    }

    #[test]
    fn selects_correct_llama_cpp_asset_across_platforms() {
        let assets = vec![
            serde_json::json!({
                "name": "llama-b13368-bin-ubuntu-x64.tar.gz",
                "browser_download_url": "https://example.com/ubuntu-cpu.tar.gz"
            }),
            serde_json::json!({
                "name": "llama-b13368-bin-ubuntu-vulkan-x64.tar.gz",
                "browser_download_url": "https://example.com/ubuntu-vulkan.tar.gz"
            }),
            serde_json::json!({
                "name": "llama-b13368-bin-ubuntu-vulkan-arm64.tar.gz",
                "browser_download_url": "https://example.com/ubuntu-vulkan-arm64.tar.gz"
            }),
            serde_json::json!({
                "name": "llama-b13368-bin-win-vulkan-x64.zip",
                "browser_download_url": "https://example.com/win-vulkan.zip"
            }),
            serde_json::json!({
                "name": "llama-b13368-bin-win-cpu-x64.zip",
                "browser_download_url": "https://example.com/win-cpu.zip"
            }),
            serde_json::json!({
                "name": "llama-b13368-bin-win-vulkan-arm64.zip",
                "browser_download_url": "https://example.com/win-vulkan-arm64.zip"
            }),
            serde_json::json!({
                "name": "llama-b13368-bin-macos-arm64.tar.gz",
                "browser_download_url": "https://example.com/macos-arm64.tar.gz"
            }),
        ];

        let (name, _) =
            select_llama_release_asset(&assets, "linux", "x86_64", RuntimeBackend::Vulkan).unwrap();
        assert!(name.contains("ubuntu-vulkan-x64"));

        let (name_cpu, _) =
            select_llama_release_asset(&assets, "linux", "x86_64", RuntimeBackend::Cpu).unwrap();
        assert!(name_cpu.contains("bin-ubuntu-x64"));

        let (arm_linux, _) =
            select_llama_release_asset(&assets, "linux", "aarch64", RuntimeBackend::Vulkan)
                .unwrap();
        assert!(arm_linux.contains("ubuntu-vulkan-arm64"));

        let (win, _) =
            select_llama_release_asset(&assets, "windows", "x86_64", RuntimeBackend::Vulkan)
                .unwrap();
        assert!(win.contains("win-vulkan-x64"));

        let (win_arm, _) =
            select_llama_release_asset(&assets, "windows", "aarch64", RuntimeBackend::Vulkan)
                .unwrap();
        assert!(win_arm.contains("win-vulkan-arm64"));

        let (mac_arm, _) =
            select_llama_release_asset(&assets, "macos", "aarch64", RuntimeBackend::Cpu).unwrap();
        assert!(mac_arm.contains("macos-arm64"));
    }

    #[test]
    fn parses_nightly_tag_text_safely() {
        assert_eq!(parse_release_tag_text("b13368\n"), Some("b13368".into()));
        assert_eq!(
            parse_release_tag_text("\n  b13409  \r\n"),
            Some("b13409".into())
        );
        assert_eq!(parse_release_tag_text(""), None);
        assert_eq!(parse_release_tag_text("   \n  "), None);
        assert_eq!(parse_release_tag_text("../evil"), None);
        assert_eq!(parse_release_tag_text("b13368/extra"), None);
        assert_eq!(parse_release_tag_text("b13368?foo=1"), None);
    }

    #[test]
    fn selects_asset_from_releases_list_skipping_drafts_and_metadata_only_releases() {
        let releases = vec![
            serde_json::json!({
                "tag_name": "b13410",
                "draft": true,
                "prerelease": true,
                "assets": [{
                    "name": "llama-b13410-bin-ubuntu-vulkan-x64.tar.gz",
                    "browser_download_url": "https://example.com/draft.tar.gz"
                }]
            }),
            serde_json::json!({
                "tag_name": "v1.2.0",
                "draft": false,
                "prerelease": false,
                "assets": [{
                    "name": "nightly-tag.txt",
                    "browser_download_url": "https://example.com/nightly-tag.txt"
                }]
            }),
            serde_json::json!({
                "tag_name": "b13409",
                "draft": false,
                "prerelease": true,
                "assets": [{
                    "name": "llama-b13409-bin-ubuntu-vulkan-x64.tar.gz",
                    "browser_download_url": "https://example.com/b13409-vulkan.tar.gz"
                }]
            }),
        ];

        let (tag, name, url) =
            select_llama_asset_from_releases(&releases, "linux", "x86_64", RuntimeBackend::Vulkan)
                .unwrap();
        assert_eq!(tag, "b13409");
        assert_eq!(name, "llama-b13409-bin-ubuntu-vulkan-x64.tar.gz");
        assert_eq!(url, "https://example.com/b13409-vulkan.tar.gz");
    }

    #[tokio::test]
    async fn resolves_asset_via_nightly_tag_indirection() {
        let (base, handle) = spawn_mock_http_server(|base| {
            let mut routes = HashMap::new();
            routes.insert(
                "/releases/latest".to_string(),
                (
                    200,
                    "application/json".to_string(),
                    serde_json::json!({
                        "tag_name": "v1.2.0",
                        "prerelease": false,
                        "assets": [{
                            "name": "nightly-tag.txt",
                            "browser_download_url": format!("{base}/download/v1.2.0/nightly-tag.txt")
                        }]
                    })
                    .to_string(),
                ),
            );
            routes.insert(
                "/download/v1.2.0/nightly-tag.txt".to_string(),
                (200, "text/plain".to_string(), "b13368\n".to_string()),
            );
            routes.insert(
                "/releases/tags/b13368".to_string(),
                (
                    200,
                    "application/json".to_string(),
                    serde_json::json!({
                        "tag_name": "b13368",
                        "prerelease": true,
                        "assets": [
                            {
                                "name": "llama-b13368-bin-ubuntu-x64.tar.gz",
                                "browser_download_url": "https://example.com/b13368-cpu.tar.gz"
                            },
                            {
                                "name": "llama-b13368-bin-ubuntu-vulkan-x64.tar.gz",
                                "browser_download_url": "https://example.com/b13368-vulkan.tar.gz"
                            }
                        ]
                    })
                    .to_string(),
                ),
            );
            routes
        })
        .await;

        let installer = ManagedAssetInstaller::new();
        let RuntimeArchive { name, url, .. } = installer
            .resolve_llama_release_asset_with_endpoints(
                &format!("{base}/releases/latest"),
                &format!("{base}/releases/tags"),
                &format!("{base}/releases?per_page=20"),
                "linux",
                "x86_64",
                RuntimeBackend::Vulkan,
            )
            .await
            .unwrap();

        assert_eq!(name, "llama-b13368-bin-ubuntu-vulkan-x64.tar.gz");
        assert_eq!(url, "https://example.com/b13368-vulkan.tar.gz");
        handle.abort();
    }

    #[tokio::test]
    async fn falls_back_to_releases_list_when_latest_has_no_matching_asset() {
        let (base, handle) = spawn_mock_http_server(|_| {
            let mut routes = HashMap::new();
            routes.insert(
                "/releases/latest".to_string(),
                (
                    200,
                    "application/json".to_string(),
                    serde_json::json!({
                        "tag_name": "v1.2.0",
                        "prerelease": false,
                        "assets": []
                    })
                    .to_string(),
                ),
            );
            routes.insert(
                "/releases?per_page=20".to_string(),
                (
                    200,
                    "application/json".to_string(),
                    serde_json::json!([
                        {
                            "tag_name": "v1.2.0",
                            "draft": false,
                            "prerelease": false,
                            "assets": []
                        },
                        {
                            "tag_name": "b13409",
                            "draft": false,
                            "prerelease": true,
                            "assets": [
                                {
                                    "name": "llama-b13409-bin-ubuntu-vulkan-x64.tar.gz",
                                    "browser_download_url": "https://example.com/b13409-vulkan.tar.gz"
                                }
                            ]
                        }
                    ])
                    .to_string(),
                ),
            );
            routes
        })
        .await;

        let installer = ManagedAssetInstaller::new();
        let RuntimeArchive { name, url, .. } = installer
            .resolve_llama_release_asset_with_endpoints(
                &format!("{base}/releases/latest"),
                &format!("{base}/releases/tags"),
                &format!("{base}/releases?per_page=20"),
                "linux",
                "x86_64",
                RuntimeBackend::Vulkan,
            )
            .await
            .unwrap();

        assert_eq!(name, "llama-b13409-bin-ubuntu-vulkan-x64.tar.gz");
        assert_eq!(url, "https://example.com/b13409-vulkan.tar.gz");
        handle.abort();
    }

    #[tokio::test]
    async fn uses_direct_latest_asset_when_present() {
        let (base, handle) = spawn_mock_http_server(|_| {
            let mut routes = HashMap::new();
            routes.insert(
                "/releases/latest".to_string(),
                (
                    200,
                    "application/json".to_string(),
                    serde_json::json!({
                        "tag_name": "b5000",
                        "prerelease": false,
                        "assets": [
                            {
                                "name": "other.zip",
                                "browser_download_url": "https://example.com/other.zip",
                                "digest": format!("sha256:{}", "a".repeat(64))
                            },
                            {
                                "name": "llama-b5000-bin-ubuntu-vulkan-x64.tar.gz",
                                "browser_download_url": "https://example.com/b5000-vulkan.tar.gz",
                                "digest": format!("sha256:{}", "B".repeat(64))
                            }
                        ]
                    })
                    .to_string(),
                ),
            );
            routes
        })
        .await;

        let installer = ManagedAssetInstaller::new();
        let RuntimeArchive { name, url, sha256 } = installer
            .resolve_llama_release_asset_with_endpoints(
                &format!("{base}/releases/latest"),
                &format!("{base}/releases/tags"),
                &format!("{base}/releases?per_page=20"),
                "linux",
                "x86_64",
                RuntimeBackend::Vulkan,
            )
            .await
            .unwrap();

        assert_eq!(name, "llama-b5000-bin-ubuntu-vulkan-x64.tar.gz");
        assert_eq!(url, "https://example.com/b5000-vulkan.tar.gz");
        assert_eq!(sha256, Some("b".repeat(64)));
        handle.abort();
    }

    #[tokio::test]
    #[ignore = "hits live GitHub API and downloads prebuilt llama.cpp runtime"]
    async fn live_installs_llama_cpp_runtime_from_github() {
        let installer = ManagedAssetInstaller::new();
        let RuntimeArchive {
            name: asset_name,
            url: download_url,
            ..
        } = installer
            .resolve_llama_release_asset(
                std::env::consts::OS,
                std::env::consts::ARCH,
                RuntimeBackend::Vulkan,
            )
            .await
            .expect("should resolve live llama.cpp asset");
        println!("resolved asset: {asset_name} -> {download_url}");

        let tmp_root =
            std::env::temp_dir().join(format!("zeta-llama-live-test-{}", std::process::id()));
        let runtime_dir = tmp_root.join("llama.cpp");
        let _ = std::fs::remove_dir_all(&tmp_root);

        installer
            .claim_task(AssetInstallKind::LlamaRuntime, "live test".into())
            .await
            .unwrap();
        installer
            .run_llama_runtime_install(RuntimeBackend::Vulkan, &runtime_dir)
            .await
            .expect("live llama.cpp runtime install should succeed");

        let exe_name = if cfg!(windows) {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        let bin = runtime_dir.join(exe_name);
        assert!(bin.is_file(), "expected {} to exist", bin.display());

        let out = std::process::Command::new(&bin)
            .arg("--version")
            .current_dir(&runtime_dir)
            .env("LD_LIBRARY_PATH", &runtime_dir)
            .output()
            .expect("should execute llama-server --version");
        assert!(
            out.status.success(),
            "llama-server --version failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        println!(
            "llama-server --version:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        let _ = std::fs::remove_dir_all(&tmp_root);
    }
}

#[cfg(test)]
mod dictionary_tests {
    use super::*;

    #[tokio::test]
    async fn download_cannot_replace_a_task_in_activation() {
        let installer = ManagedAssetInstaller::new();
        installer
            .claim_task(AssetInstallKind::RimeDict, String::new())
            .await
            .unwrap();
        installer
            .update_task("activating", "启用", 0, 0, None)
            .await;
        assert!(
            installer
                .claim_task(AssetInstallKind::LlamaRuntime, String::new())
                .await
                .is_err()
        );
        installer.update_task("failed", "失败", 0, 0, None).await;
        installer
            .claim_task(AssetInstallKind::RimeDict, String::new())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn files_alone_do_not_mean_a_working_input_engine() {
        let root = tempfile::tempdir().unwrap();
        for name in ["rime_ice.schema.yaml", "wanxiang-lts-zh-hans.gram"] {
            std::fs::write(root.path().join(name), "incomplete").unwrap();
        }
        let mut config = ZetaConfig::default();
        config.general.rime_schema = "rime_ice".into();
        config.general.rime_shared_data_dir = root.path().into();
        let status = ManagedAssetInstaller::new()
            .status(&config, "mock", None)
            .await;
        assert!(!status.rime_schema_ready);
        assert!(!status.rime_ice_installed);
        assert!(!status.wanxiang_gram_installed);
    }
}

#[cfg(test)]
mod transfer_tests {
    use super::*;

    #[tokio::test]
    async fn corrupt_or_truncated_download_is_rejected_before_unpacking() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let task = tokio::spawn(async move {
            for body in [b"bad".as_slice(), b"a", b"abc"] {
                let (mut client, _) = server.accept().await.unwrap();
                let mut request = BufReader::new(&mut client);
                let mut line = String::new();
                loop {
                    line.clear();
                    assert!(request.read_line(&mut line).await.unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                client
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
                client.write_all(body).await.unwrap();
            }
        });
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("bundle");
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let installer = ManagedAssetInstaller::new();
        for _ in 0..2 {
            assert!(
                installer
                    .download_with_fallback(&[&url], &destination, "test", Some(digest))
                    .await
                    .is_err()
            );
        }
        installer
            .download_with_fallback(&[&url], &destination, "test", Some(digest))
            .await
            .unwrap();
        assert_eq!(std::fs::read(destination).unwrap(), b"abc");
        task.await.unwrap();
    }
}
