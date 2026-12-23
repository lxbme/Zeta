//! One shared handle for all sessions and the personal dictionary. librime
//! permits exactly one runtime per process, so deploy in a short-lived child
//! before closing the active engine for the final switch.
#[cfg(feature = "rime")]
use anyhow::Context;
use anyhow::Result;
use std::sync::{Arc, RwLock};
use zeta_assets::{ActiveRime, PreparedRime};
use zeta_core::{
    MockPinyinEngine, PinyinCandidate, PinyinEngine, ZetaConfig, pinyin::PinyinBigrams,
};

struct Backend {
    engine: Box<dyn PinyinEngine>,
    active: Option<ActiveRime>,
}

impl Backend {
    fn mock() -> Self {
        Self {
            engine: Box::new(MockPinyinEngine::default()),
            active: None,
        }
    }

    #[cfg(feature = "rime")]
    fn open(mut deployment: ActiveRime, learning: bool) -> Result<Self> {
        use zeta_rime::RimePinyinEngine as Rime;
        let ActiveRime {
            shared,
            user,
            schema,
            ..
        } = &deployment;
        let ordinary = || Rime::new(shared, user, schema);
        // A bundled dictionary may contain only sources on first launch.
        // Finish maintenance and release the ordinary runtime before opening
        // the isolated learning profile against the newly deployed tables.
        if learning && schema == "rime_ice" && !Rime::learning_tables_ready(user) {
            drop(ordinary()?);
        }
        let engine = if learning {
            Rime::new_with_learning(shared, user, schema).or_else(|err| {
                tracing::warn!(%err, "private Rime learning unavailable, using ordinary Rime");
                ordinary()
            })?
        } else {
            ordinary()?
        };
        deployment.wanxiang = engine.wanxiang_configured() && deployment.grammar_file().is_some();
        Ok(Self {
            engine: Box::new(engine),
            active: Some(deployment),
        })
    }
}

pub struct LivePinyin {
    backend: RwLock<Backend>,
    pub can_install: bool,
}

impl LivePinyin {
    pub fn start(config: &ZetaConfig, mock: bool, personal: bool) -> Self {
        let can_install = cfg!(feature = "rime") && !mock;
        #[cfg(feature = "rime")]
        if can_install {
            let general = &config.general;
            let configured = general
                .rime_shared_data_dir
                .join(format!("{}.schema.yaml", general.rime_schema));
            let (shared, schema) = if configured.is_file() {
                (
                    general.rime_shared_data_dir.clone(),
                    general.rime_schema.clone(),
                )
            } else {
                zeta_core::auto_detect_rime_assets()
            };
            let current = ActiveRime {
                shared,
                user: config.resolved_rime_user_dir(),
                schema,
                wanxiang: false,
            };
            match Backend::open(current, general.rime_manual_learning && personal) {
                Ok(backend) => {
                    return Self {
                        backend: RwLock::new(backend),
                        can_install,
                    };
                }
                Err(err) => {
                    tracing::warn!(%err, "failed to initialize librime, falling back to mock pinyin")
                }
            }
        }
        #[cfg(not(feature = "rime"))]
        let _ = (config, personal);
        Self {
            backend: RwLock::new(Backend::mock()),
            can_install,
        }
    }

    pub fn active(&self) -> Option<ActiveRime> {
        self.backend.read().unwrap().active.clone()
    }

    #[cfg(feature = "rime")]
    fn switch(
        &self,
        next: ActiveRime,
        learning: bool,
        save: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let mut guard = self.backend.write().unwrap();
        let previous = guard.active.clone();
        let was_learning = guard.engine.supports_word_learning();
        // No other owner holds a reference to the native engine. Readers wait
        // here and can never observe this temporary backend.
        *guard = Backend::mock();
        let wanted_grammar = next.wanxiang;
        let result = Backend::open(next, learning).and_then(|backend| {
            anyhow::ensure!(
                !wanted_grammar || backend.active.as_ref().is_some_and(|a| a.wanxiang),
                "万象语言模型没有启用，请检查 librime 的 Octagram 插件"
            );
            save()?;
            Ok(backend)
        });
        match result {
            Ok(backend) => {
                *guard = backend;
                Ok(())
            }
            Err(err) => {
                if let Some(old) = previous {
                    *guard = Backend::open(old, was_learning).with_context(|| {
                        format!("启用失败，恢复上一个方案也失败了，请重新启动 Zeta。{err:#}")
                    })?;
                }
                Err(err)
            }
        }
    }
}

impl PinyinEngine for LivePinyin {
    fn name(&self) -> &'static str {
        self.backend.read().unwrap().engine.name()
    }
    fn supports_word_learning(&self) -> bool {
        self.backend.read().unwrap().engine.supports_word_learning()
    }
    fn learn_word(&self, syllables: &[&str], text: &str) -> Result<bool> {
        self.backend
            .read()
            .unwrap()
            .engine
            .learn_word(syllables, text)
    }
    fn forget_word(&self, syllables: &[&str], text: &str) -> Result<bool> {
        self.backend
            .read()
            .unwrap()
            .engine
            .forget_word(syllables, text)
    }
    fn clear_learned_words(&self) -> Result<()> {
        self.backend.read().unwrap().engine.clear_learned_words()
    }
    fn query(&self, raw: &str, limit: usize) -> Vec<PinyinCandidate> {
        self.backend.read().unwrap().engine.query(raw, limit)
    }
    fn query_words(&self, syllables: &[&str]) -> Vec<String> {
        self.backend.read().unwrap().engine.query_words(syllables)
    }
    fn query_characters(&self, syllable: &str) -> Vec<char> {
        self.backend
            .read()
            .unwrap()
            .engine
            .query_characters(syllable)
    }
    fn bigrams(&self) -> Option<Arc<PinyinBigrams>> {
        self.backend.read().unwrap().engine.bigrams()
    }
}

#[cfg(feature = "rime")]
pub fn deploy(shared: &std::path::Path) -> Result<()> {
    let user = shared.parent().context("缺少部署目录")?.join("user");
    let engine = zeta_rime::RimePinyinEngine::new(shared, &user, "rime_ice")?;
    anyhow::ensure!(
        engine.query("nihao", 16).iter().any(|c| c.text == "你好"),
        "雾凇拼音试打失败"
    );
    if shared.join("wanxiang-lts-zh-hans.gram").is_file() {
        anyhow::ensure!(
            engine.wanxiang_configured(),
            "万象语言模型没有启用，请检查 librime 的 Octagram 插件"
        );
    }
    Ok(())
}

impl super::DaemonState {
    #[cfg(feature = "rime")]
    pub async fn activate_rime(&self, bundle: PreparedRime) -> Result<()> {
        let target = self.config_path.as_deref().context("无法定位配置文件")?;
        let mut child = tokio::process::Command::new(std::env::current_exe()?);
        child
            .arg("--deploy-rime")
            .arg(bundle.shared())
            .kill_on_drop(true);
        let output = tokio::time::timeout(std::time::Duration::from_secs(180), child.output())
            .await
            .context("部署词库超时，请重试")??;
        anyhow::ensure!(
            output.status.success(),
            "部署词库失败，{}",
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .last()
                .unwrap_or("请重试")
        );

        // Serialize with settings changes, but never hold any input locks while
        // downloading or compiling the dictionaries. Persist only the Rime change.
        let _change = self.config_changes.lock().await;
        let mut disk = ZetaConfig::load_or_default(Some(target))?;
        bundle.configure(&mut disk);
        disk.validate()?;
        let mut rt = self.runtime.write().await;
        let mut sessions = self.sessions.lock().await;
        let next = ActiveRime {
            shared: bundle.shared(),
            user: bundle.user(),
            schema: "rime_ice".into(),
            wanxiang: bundle.include_wanxiang,
        };
        let learning = rt.config.general.rime_manual_learning && self.personal.is_some();
        let result = self.pinyin.switch(next, learning, || {
            disk.save_to(target).context("无法保存词库设置")
        });
        if result.is_ok() {
            bundle.configure(&mut rt.config);
            bundle.keep();
        }
        // A restored engine also has a fresh private learning profile.
        if let Some(personal) = &self.personal {
            personal.replay();
        }
        result?;
        rt.reload_count += 1;
        for entry in sessions.values_mut() {
            entry.engine.reset();
            entry.manual.cancel_pending();
            entry.collection = None;
            entry.async_update = None;
            if let Some(task) = entry.pending_llm.take() {
                task.abort();
            }
            if let Some(task) = entry.pending_semantic.take() {
                task.abort();
            }
            entry
                .engine
                .apply_hot_reload(rt.config.clone(), rt.lexicon.clone());
        }
        Ok(())
    }

    #[cfg(not(feature = "rime"))]
    pub async fn activate_rime(&self, _: PreparedRime) -> Result<()> {
        anyhow::bail!("当前版本未包含 Rime 引擎")
    }
}

#[cfg(all(test, feature = "rime"))]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    #[ignore = "requires Rime Ice and librime with private word learning"]
    fn first_run_deploys_and_enables_learning_without_restart() {
        let root = tempfile::tempdir().unwrap();
        let mut cfg = ZetaConfig::default();
        cfg.general.rime_manual_learning = true;
        cfg.general.rime_user_data_dir = Some(root.path().join("new-user"));
        let decoder = LivePinyin::start(&cfg, false, true);
        assert!(
            decoder
                .query("nihao", 10)
                .iter()
                .any(|word| word.text == "你好")
        );
        assert!(decoder.supports_word_learning());
    }

    #[test]
    fn failed_config_save_reopens_the_previous_decoder_for_existing_clients() {
        let shared = Path::new("/usr/share/rime-data");
        if !shared.join("pinyin_simp.schema.yaml").is_file() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut cfg = ZetaConfig::default();
        cfg.general.rime_shared_data_dir = shared.into();
        cfg.general.rime_user_data_dir = Some(root.path().join("previous"));
        cfg.general.rime_schema = "pinyin_simp".into();
        let decoder = Arc::new(LivePinyin::start(&cfg, false, false));
        let client: Arc<dyn PinyinEngine> = decoder.clone();
        let old = decoder.active().unwrap();
        let mut next = old.clone();
        next.user = root.path().join("next");
        // A file in the parent position makes atomic persistence impossible.
        let file = root.path().join("file");
        std::fs::write(&file, "existing").unwrap();
        let mut attempted = false;
        let result = decoder.switch(next, false, || {
            attempted = true;
            cfg.save_to(&file.join("config.toml"))
        });
        assert!(attempted && result.is_err());
        assert_eq!(decoder.active().unwrap().user, old.user);
        assert!(
            client
                .query("nihao", 10)
                .iter()
                .any(|word| word.text == "你好")
        );
        assert_eq!(std::fs::read_to_string(file).unwrap(), "existing");
    }
}
