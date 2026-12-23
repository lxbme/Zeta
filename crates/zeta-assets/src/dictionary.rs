use super::*;

// Update each pinned URL and digest together. A stale mirror must never feed
// unverified schema scripts or binary data to librime.
const ICE_URLS: &[&str] = &[
    "https://github.com/iDvel/rime-ice/archive/a324536f15d62f0f46315c4ee93f58d01d294342.zip",
    "https://ghfast.top/https://github.com/iDvel/rime-ice/archive/a324536f15d62f0f46315c4ee93f58d01d294342.zip",
];
const ICE_DIGEST: &str = "e633e0209b36caf537da75dcb17d77e684af623a4347b0066b65fe2327c74fe5";
const GRAM_URLS: &[&str] = &[
    "https://github.com/amzxyz/rime-wanxiang-data/releases/download/LTS/wanxiang-lts-zh-hans.gram",
    "https://ghfast.top/https://github.com/amzxyz/rime-wanxiang-data/releases/download/LTS/wanxiang-lts-zh-hans.gram",
];
const GRAM_DIGEST: &str = "f524299e34277883f36068ec2cd036bac91d16656c39f66279c91408aa0a742b";
pub(super) const GRAM: &str = "wanxiang-lts-zh-hans.gram";

/// Captured when an engine actually opens, independent of later config reloads.
#[derive(Clone, Debug)]
pub struct ActiveRime {
    pub shared: PathBuf,
    pub user: PathBuf,
    pub schema: String,
    pub wanxiang: bool,
}

impl ActiveRime {
    pub fn grammar_file(&self) -> Option<PathBuf> {
        [self.user.join(GRAM), self.shared.join(GRAM)]
            .into_iter()
            .find(|p| p.is_file())
    }
}

/// A private generation. No file is written over an existing deployment.
/// Dropping the generation before the config switch rolls back all its files.
pub struct PreparedRime {
    root: tempfile::TempDir,
    pub include_wanxiang: bool,
}

impl PreparedRime {
    fn new(parent: &Path, include_wanxiang: bool) -> Result<Self> {
        std::fs::create_dir_all(parent)?;
        let root = tempfile::Builder::new()
            .prefix("bundle-")
            .tempdir_in(parent)?;
        Ok(Self {
            root,
            include_wanxiang,
        })
    }

    pub fn shared(&self) -> PathBuf {
        self.root.path().join("shared")
    }
    pub fn user(&self) -> PathBuf {
        self.root.path().join("user")
    }

    pub fn configure(&self, config: &mut ZetaConfig) {
        config.general.rime_shared_data_dir = self.shared();
        config.general.rime_user_data_dir = Some(self.user());
        config.general.rime_schema = "rime_ice".into();
    }

    /// Called immediately after the atomic configuration write.
    pub fn keep(self) {
        let _ = self.root.keep();
    }
}

impl ManagedAssetInstaller {
    pub async fn start_rime_dict_install<F, Fut>(
        self: &Arc<Self>,
        include_wanxiang: bool,
        mirror: DownloadMirror,
        activate: F,
    ) -> Result<String>
    where
        F: FnOnce(PreparedRime) -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send,
    {
        self.claim_task(AssetInstallKind::RimeDict, "正在准备安装雾凇拼音".into())
            .await?;
        let parent = default_rime_ice_dir().join("versions");
        let detail = parent.display().to_string();
        let installer = self.clone();
        tokio::spawn(async move {
            let result = async {
                let bundle = installer
                    .prepare_rime(&parent, include_wanxiang, mirror)
                    .await?;
                installer
                    .update_task("activating", "正在部署词库并验证输入", 0, 0, None)
                    .await;
                activate(bundle).await
            }
            .await;
            match result {
                Ok(()) => {
                    let message = if include_wanxiang {
                        "雾凇拼音和万象语言模型已启用"
                    } else {
                        "雾凇拼音已启用"
                    };
                    installer
                        .update_task("completed", message, 0, 0, None)
                        .await;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Rime installation failed");
                    installer
                        .update_task("failed", "词库未启用，请重试", 0, 0, Some(format!("{e:#}")))
                        .await;
                }
            }
        });
        Ok(detail)
    }

    async fn prepare_rime(
        &self,
        parent: &Path,
        include_wanxiang: bool,
        mirror: DownloadMirror,
    ) -> Result<PreparedRime> {
        let bundle = PreparedRime::new(parent, include_wanxiang)?;
        let archive = bundle.root.path().join("ice.zip");
        self.download_with_fallback(
            &ordered_urls(ICE_URLS, mirror),
            &archive,
            "正在下载雾凇拼音",
            Some(ICE_DIGEST),
        )
        .await
        .context("雾凇拼音下载失败")?;
        self.update_task("extracting", "正在解压雾凇拼音", 0, 0, None)
            .await;
        let shared = bundle.shared();
        tokio::task::spawn_blocking(move || -> Result<()> {
            extract_zip_strip_root(&archive, &shared)?;
            std::fs::remove_file(archive)?;
            anyhow::ensure!(
                shared.join("rime_ice.schema.yaml").is_file(),
                "压缩包缺少雾凇拼音方案"
            );
            Ok(())
        })
        .await??;
        if include_wanxiang {
            self.download_with_fallback(
                &ordered_urls(GRAM_URLS, mirror),
                &bundle.shared().join(GRAM),
                "正在下载万象语言模型",
                Some(GRAM_DIGEST),
            )
            .await
            .context("万象语言模型下载失败")?;
            ensure_wanxiang_custom_yaml(&bundle.shared())?;
        }
        Ok(bundle)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abandoned_staging_does_not_replace_or_delete_the_user_profile() {
        let root = tempfile::tempdir().unwrap();
        let old_profile = root.path().join("default.custom.yaml");
        std::fs::write(&old_profile, "old schema").unwrap();
        let staged = PreparedRime::new(root.path(), false).unwrap();
        let mut cfg = ZetaConfig::default();
        staged.configure(&mut cfg);
        let path = cfg.general.rime_shared_data_dir;
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("ice.zip"), "partial").unwrap();
        drop(staged);
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(old_profile).unwrap(), "old schema");
    }
}
