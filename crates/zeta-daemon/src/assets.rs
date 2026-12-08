//! Managed asset & runtime installer for `zeta-daemon`:
//! 1. Rime dictionary bundle (`rime-ice` + optional `wanxiang-lts-zh-hans.gram`) into `~/.local/share/zeta/rime-ice/`.
//! 2. Official prebuilt `llama.cpp` runtime (`llama-server` + companion `.so`/`.dll` libs) into `~/.local/share/zeta/runtime/llama.cpp/`.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;
use zeta_core::{
    DownloadMirror, ZetaConfig, default_llama_runtime_dir, default_rime_ice_dir,
    find_llama_server_bin,
};
use zeta_protocol::{AssetInstallKind, AssetStatusDto, AssetTaskProgressDto, RuntimeBackend};

const RIME_ICE_ARCHIVE_URLS: &[&str] = &[
    "https://github.com/iDvel/rime-ice/archive/refs/heads/main.zip",
    "https://ghfast.top/https://github.com/iDvel/rime-ice/archive/refs/heads/main.zip",
];

const WANXIANG_GRAM_URLS: &[&str] = &[
    "https://github.com/amzxyz/RIME-LMDG/releases/download/LTS/wanxiang-lts-zh-hans.gram",
    "https://ghfast.top/https://github.com/amzxyz/RIME-LMDG/releases/download/LTS/wanxiang-lts-zh-hans.gram",
];

const LLAMA_CPP_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/ggml-org/llama.cpp/releases/latest";

pub struct ManagedAssetInstaller {
    http: reqwest::Client,
    task: Mutex<Option<AssetTaskProgressDto>>,
}

impl ManagedAssetInstaller {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .user_agent(format!("zeta-ime/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            task: Mutex::new(None),
        }
    }

    pub async fn status(&self, cfg: &ZetaConfig, active_pinyin_engine: &str) -> AssetStatusDto {
        let rime_shared = &cfg.general.rime_shared_data_dir;
        let schema_file = rime_shared.join(format!("{}.schema.yaml", cfg.general.rime_schema));
        let rime_ice_dir = default_rime_ice_dir();
        let rime_ice_installed = rime_ice_dir.join("rime_ice.schema.yaml").exists()
            || rime_shared.join("rime_ice.schema.yaml").exists();

        let gram_candidates = [
            rime_ice_dir.join("wanxiang-lts-zh-hans.gram"),
            rime_shared.join("wanxiang-lts-zh-hans.gram"),
            cfg.resolved_rime_user_dir()
                .join("wanxiang-lts-zh-hans.gram"),
        ];
        let found_gram = gram_candidates.iter().find(|p| p.exists()).cloned();
        let wanxiang_gram_installed = found_gram.is_some();
        let wanxiang_gram_path = found_gram
            .unwrap_or_else(|| rime_ice_dir.join("wanxiang-lts-zh-hans.gram"))
            .display()
            .to_string();

        let llama_bin = find_llama_server_bin(&cfg.llm.managed_local);
        let active_task = self.task.lock().await.clone();

        AssetStatusDto {
            rime_shared_dir: rime_shared.display().to_string(),
            rime_schema: cfg.general.rime_schema.clone(),
            rime_schema_ready: schema_file.exists(),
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
            if matches!(cur.stage.as_str(), "downloading" | "extracting" | "resolving") {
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
            t.stage = stage.to_string();
            t.message = message.into();
            t.downloaded_bytes = downloaded;
            if total > 0 || stage == "completed" {
                t.total_bytes = total;
            }
            t.error = error;
        }
    }

    pub async fn start_rime_dict_install(
        self: &Arc<Self>,
        include_wanxiang: bool,
        mirror: DownloadMirror,
        config_path: Option<PathBuf>,
    ) -> Result<String> {
        self.claim_task(
            AssetInstallKind::RimeDict,
            "正在准备下载雾凇拼音 (rime-ice) 词库...".into(),
        )
        .await?;

        let dest_dir = default_rime_ice_dir();
        let detail = dest_dir.display().to_string();
        let me = self.clone();
        tokio::spawn(async move {
            let res = me
                .run_rime_dict_install(include_wanxiang, mirror, &dest_dir, config_path)
                .await;
            if let Err(e) = res {
                let err = format!("{e:#}");
                tracing::warn!(error = %err, "rime-ice dictionary install failed");
                me.update_task("failed", "词库安装失败", 0, 0, Some(err))
                    .await;
            }
        });
        Ok(detail)
    }

    async fn run_rime_dict_install(
        &self,
        include_wanxiang: bool,
        mirror: DownloadMirror,
        dest_dir: &Path,
        config_path: Option<PathBuf>,
    ) -> Result<()> {
        if let Some(parent) = dest_dir.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let zip_path = dest_dir.with_extension("zip.part");

        let urls = ordered_urls(RIME_ICE_ARCHIVE_URLS, mirror);
        self.download_with_fallback(&urls, &zip_path, "正在下载雾凇拼音 (rime-ice)...")
            .await
            .context("downloading rime-ice archive")?;

        self.update_task("extracting", "正在解压雾凇拼音词库...", 0, 0, None)
            .await;
        let zip_clone = zip_path.clone();
        let dest_clone = dest_dir.to_path_buf();
        tokio::task::spawn_blocking(move || extract_zip_strip_root(&zip_clone, &dest_clone))
            .await
            .context("join extract task")??;
        let _ = tokio::fs::remove_file(&zip_path).await;

        if include_wanxiang {
            let gram_part = dest_dir.join("wanxiang-lts-zh-hans.gram.part");
            let gram_final = dest_dir.join("wanxiang-lts-zh-hans.gram");
            let gram_urls = ordered_urls(WANXIANG_GRAM_URLS, mirror);
            self.download_with_fallback(
                &gram_urls,
                &gram_part,
                "正在下载万象语言模型 (wanxiang-lts-zh-hans.gram)...",
            )
            .await
            .context("downloading wanxiang gram")?;
            tokio::fs::rename(&gram_part, &gram_final).await?;
            ensure_wanxiang_custom_yaml(dest_dir)?;
        }

        // Persist updated Rime directory & schema into config.toml so restart picks it up immediately.
        let cfg_target = config_path.or_else(ZetaConfig::default_config_path);
        if let Some(cfg_path) = cfg_target {
            let mut cfg = ZetaConfig::load_or_default(Some(&cfg_path)).unwrap_or_default();
            cfg.general.rime_shared_data_dir = dest_dir.to_path_buf();
            cfg.general.rime_schema = "rime_ice".to_string();
            let _ = cfg.save_to(&cfg_path);
        }

        self.update_task(
            "completed",
            "词库已安装就绪（重启 zeta-daemon 后生效）",
            1,
            1,
            None,
        )
        .await;
        tracing::info!(dir = %dest_dir.display(), include_wanxiang, "rime-ice dictionary installed");
        Ok(())
    }

    pub async fn start_llama_runtime_install(
        self: &Arc<Self>,
        backend: RuntimeBackend,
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
            let res = me.run_llama_runtime_install(backend, &runtime_dir).await;
            if let Err(e) = res {
                let err = format!("{e:#}");
                tracing::warn!(error = %err, "llama.cpp runtime install failed");
                me.update_task("failed", "llama-server 运行时安装失败", 0, 0, Some(err))
                    .await;
            }
        });
        Ok(detail)
    }

    async fn run_llama_runtime_install(
        &self,
        backend: RuntimeBackend,
        runtime_dir: &Path,
    ) -> Result<()> {
        let effective_backend = resolve_runtime_backend(backend);
        let release: serde_json::Value = self
            .http
            .get(LLAMA_CPP_LATEST_RELEASE_API)
            .send()
            .await
            .context("fetching llama.cpp latest release metadata")?
            .error_for_status()?
            .json()
            .await?;

        let assets = release
            .get("assets")
            .and_then(|v| v.as_array())
            .context("GitHub release missing assets list")?;

        let (asset_name, download_url) = select_llama_release_asset(
            assets,
            std::env::consts::OS,
            std::env::consts::ARCH,
            effective_backend,
        )
        .with_context(|| {
            format!(
                "no matching llama.cpp prebuilt asset found for {}/{} ({:?})",
                std::env::consts::OS,
                std::env::consts::ARCH,
                effective_backend
            )
        })?;

        if let Some(parent) = runtime_dir.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let archive_path = runtime_dir.with_extension("archive.part");
        let urls = [
            download_url.clone(),
            format!("https://ghfast.top/{download_url}"),
        ];
        let url_refs: Vec<&str> = urls.iter().map(|s| s.as_str()).collect();
        self.download_with_fallback(
            &url_refs,
            &archive_path,
            &format!("正在下载 {asset_name}..."),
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

        let staging_dir = runtime_dir.with_extension("staging");
        let _ = tokio::fs::remove_dir_all(&staging_dir).await;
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
        let _ = tokio::fs::remove_dir_all(&staging_dir).await;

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

        self.update_task(
            "completed",
            format!("llama-server ({asset_name}) 已安装就绪"),
            1,
            1,
            None,
        )
        .await;
        tracing::info!(dir = %runtime_dir.display(), asset = %asset_name, "installed prebuilt llama-server runtime");
        Ok(())
    }

    async fn download_with_fallback(
        &self,
        urls: &[&str],
        dest: &Path,
        label: &str,
    ) -> Result<()> {
        let mut last_err = None;
        for url in urls {
            match self.stream_download(url, dest, label).await {
                Ok(()) => return Ok(()),
                Err(e) => {
                    tracing::debug!(url = %url, error = %e, "asset download attempt failed; trying next mirror");
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no download URLs configured")))
    }

    async fn stream_download(&self, url: &str, dest: &Path, label: &str) -> Result<()> {
        self.update_task("downloading", label, 0, 0, None).await;
        let mut resp = self.http.get(url).send().await?.error_for_status()?;
        let total = resp.content_length().unwrap_or(0);
        let mut file = tokio::fs::File::create(dest).await?;
        let mut downloaded: u64 = 0;

        while let Some(chunk) = resp.chunk().await? {
            file.write_all(&chunk).await?;
            downloaded += chunk.len() as u64;
            self.update_task("downloading", label, downloaded, total, None)
                .await;
        }
        file.flush().await?;
        Ok(())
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
        ("windows", "x86_64", RuntimeBackend::Vulkan) => {
            vec!["bin-win-vulkan-x64", "bin-win-cpu-x64"]
        }
        ("windows", "x86_64", _) => vec!["bin-win-cpu-x64", "bin-win-vulkan-x64"],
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

fn ensure_wanxiang_custom_yaml(dest_dir: &Path) -> Result<()> {
    let custom_path = dest_dir.join("rime_ice.custom.yaml");
    if custom_path.exists() {
        return Ok(());
    }
    let body = "\
patch:
  grammar/language: wanxiang-lts-zh-hans
  grammar/collocation_max_length: 5
  grammar/collocation_min_length: 2
  translator/contextual_suggestions: true
  translator/max_homophones: 7
  translator/max_homographs: 7
";
    std::fs::write(custom_path, body)?;
    Ok(())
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

    #[test]
    fn selects_correct_llama_cpp_asset_across_platforms() {
        let assets = vec![
            serde_json::json!({
                "name": "llama-b5000-bin-ubuntu-x64.tar.gz",
                "browser_download_url": "https://example.com/ubuntu-cpu.tar.gz"
            }),
            serde_json::json!({
                "name": "llama-b5000-bin-ubuntu-vulkan-x64.tar.gz",
                "browser_download_url": "https://example.com/ubuntu-vulkan.tar.gz"
            }),
            serde_json::json!({
                "name": "llama-b5000-bin-win-vulkan-x64.zip",
                "browser_download_url": "https://example.com/win-vulkan.zip"
            }),
            serde_json::json!({
                "name": "llama-b5000-bin-win-cpu-x64.zip",
                "browser_download_url": "https://example.com/win-cpu.zip"
            }),
        ];

        let (name, _) =
            select_llama_release_asset(&assets, "linux", "x86_64", RuntimeBackend::Vulkan)
                .unwrap();
        assert!(name.contains("ubuntu-vulkan-x64"));

        let (name_cpu, _) =
            select_llama_release_asset(&assets, "linux", "x86_64", RuntimeBackend::Cpu).unwrap();
        assert!(name_cpu.contains("bin-ubuntu-x64"));

        let (win, _) =
            select_llama_release_asset(&assets, "windows", "x86_64", RuntimeBackend::Vulkan)
                .unwrap();
        assert!(win.contains("win-vulkan-x64"));
    }
}
