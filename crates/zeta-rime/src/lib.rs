mod learning;
use learning::{Runtime, Session};
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use libc::{c_char, c_int};
use zeta_core::context::is_han;
use zeta_core::pinyin::{CHARACTER_SCAN_LIMIT, PinyinBigrams, unique_characters};
use zeta_core::{PinyinCandidate, PinyinEngine};

#[repr(C)]
struct ZetaRimeCandidate {
    text: *mut c_char,
    comment: *mut c_char,
    remaining: *mut c_char,
}

#[derive(Debug, Clone)]
struct RawRimeItem {
    text: String,
    comment: Option<String>,
    remaining: Option<String>,
}

fn has_cjk(s: &str) -> bool {
    s.chars().any(is_han)
}

fn is_pure_cjk(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_han)
}

fn is_emoji_or_symbol_only(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| is_han(c) || c.is_ascii_alphanumeric())
}

fn query_raw(session: &Session, raw_pinyin: &str, max: usize) -> Vec<RawRimeItem> {
    if session.id == 0 || raw_pinyin.is_empty() || max == 0 {
        return Vec::new();
    }
    let Ok(c_input) = CString::new(raw_pinyin) else {
        return Vec::new();
    };
    let clamped = max.min(CHARACTER_SCAN_LIMIT);
    let mut buf: Vec<ZetaRimeCandidate> = (0..clamped)
        .map(|_| ZetaRimeCandidate {
            text: std::ptr::null_mut(),
            comment: std::ptr::null_mut(),
            remaining: std::ptr::null_mut(),
        })
        .collect();

    let count = unsafe {
        zeta_rime_query(
            session.id,
            c_input.as_ptr(),
            clamped as c_int,
            session.profile.is_none() as c_int,
            buf.as_mut_ptr(),
        )
    };
    if count <= 0 {
        return Vec::new();
    }

    let mut items = Vec::with_capacity(count as usize);
    for item in buf.iter().take(count as usize) {
        if item.text.is_null() {
            continue;
        }
        let text = unsafe { CStr::from_ptr(item.text) }
            .to_string_lossy()
            .into_owned();
        let comment = if item.comment.is_null() {
            None
        } else {
            let c = unsafe { CStr::from_ptr(item.comment) }
                .to_string_lossy()
                .into_owned();
            if c.is_empty() { None } else { Some(c) }
        };
        let remaining = if item.remaining.is_null() {
            None
        } else {
            let r = unsafe { CStr::from_ptr(item.remaining) }
                .to_string_lossy()
                .into_owned();
            if r.is_empty() { None } else { Some(r) }
        };
        items.push(RawRimeItem {
            text,
            comment,
            remaining,
        });
    }

    unsafe {
        zeta_rime_free_candidates(buf.as_mut_ptr(), count);
    }

    items
}

unsafe extern "C" {
    fn zeta_rime_init(
        shared_data_dir: *const c_char,
        user_data_dir: *const c_char,
        schema_id: *const c_char,
        staging_dir: *const c_char,
        out_session: *mut usize,
    ) -> c_int;

    fn zeta_rime_query(
        session: usize,
        raw_pinyin: *const c_char,
        max_results: c_int,
        allow_simulation: c_int,
        out_buf: *mut ZetaRimeCandidate,
    ) -> c_int;

    fn zeta_rime_free_candidates(buf: *mut ZetaRimeCandidate, count: c_int);

    fn zeta_rime_wanxiang_configured() -> c_int;
    fn zeta_rime_shutdown(session: usize);
}

/// Cross-platform `PinyinEngine` backed by `librime` via pure C ABI.
pub struct RimePinyinEngine {
    session: Mutex<Session>,
    _runtime: Runtime,
    schema: String,
    bigrams: Option<Arc<PinyinBigrams>>,
    // Cache the static character lists
    // by valid syllable, never a user's composition or selected phrase.
    character_cache: Mutex<HashMap<String, Vec<char>>>,
}

impl RimePinyinEngine {
    pub fn new(shared_data_dir: &Path, user_data_dir: &Path, schema_id: &str) -> Result<Self> {
        Self::open(shared_data_dir, user_data_dir, schema_id, false)
    }

    pub fn learning_tables_ready(user: &Path) -> bool {
        let build = user.join("build");
        [
            "rime_ice.schema.yaml",
            "rime_ice.prism.bin",
            "rime_ice.table.bin",
        ]
        .iter()
        .all(|file| build.join(file).is_file())
    }

    /// Use only deployed assets and a private, initially empty UserDB.
    /// The caller must replay persisted words after each startup.
    pub fn new_with_learning(
        shared_data_dir: &Path,
        user_data_dir: &Path,
        schema_id: &str,
    ) -> Result<Self> {
        Self::open(shared_data_dir, user_data_dir, schema_id, true)
    }

    fn open(
        shared_data_dir: &Path,
        user_data_dir: &Path,
        schema_id: &str,
        learning: bool,
    ) -> Result<Self> {
        let runtime = Runtime::acquire()?;
        if !shared_data_dir.exists() {
            bail!(
                "librime shared data directory does not exist: {}",
                shared_data_dir.display()
            );
        }
        let staging = user_data_dir.join("build");
        let profile = if learning {
            anyhow::ensure!(
                schema_id == "rime_ice" && Self::learning_tables_ready(user_data_dir),
                "word learning requires a deployed rime_ice schema"
            );
            Some(learning::private_profile()?)
        } else {
            None
        };
        let user_data_dir = profile.as_ref().map_or(user_data_dir, |p| p.path());
        std::fs::create_dir_all(user_data_dir).with_context(|| {
            format!(
                "creating rime user data directory {}",
                user_data_dir.display()
            )
        })?;

        // Ensure default.custom.yaml activates the configured schema cleanly
        let custom_yaml = user_data_dir.join("default.custom.yaml");
        if !learning && !custom_yaml.exists() {
            let content =
                format!("patch:\n  schema_list:\n    - schema: {schema_id}\n  menu/page_size: 8\n");
            std::fs::write(&custom_yaml, content)?;
        }

        let shared_c = CString::new(shared_data_dir.to_string_lossy().as_ref())?;
        let user_c = CString::new(
            user_data_dir
                .to_str()
                .context("invalid Rime profile path")?,
        )?;
        let schema_c = CString::new(schema_id)?;
        let staging_c = CString::new(staging.to_string_lossy().as_ref())?;
        let mut session: usize = 0;

        let rc = unsafe {
            zeta_rime_init(
                shared_c.as_ptr(),
                user_c.as_ptr(),
                schema_c.as_ptr(),
                if learning {
                    staging_c.as_ptr()
                } else {
                    std::ptr::null()
                },
                &mut session,
            )
        };
        if rc != 0 || session == 0 {
            bail!("zeta_rime_init failed with code {rc}");
        }

        tracing::info!(
            schema = schema_id,
            shared = %shared_data_dir.display(),
            user = %user_data_dir.display(),
            "initialized librime pinyin engine"
        );

        let session = Session::new(session, profile);
        if let Err(e) = session.validate() {
            unsafe { zeta_rime_shutdown(session.id) };
            return Err(e);
        }
        // librime can report a selected schema even when its table failed to
        // load. Check the same decoder used for typing before reporting ready.
        if matches!(schema_id, "rime_ice" | "pinyin_simp")
            && !query_raw(&session, "nihao", 16)
                .iter()
                .any(|item| has_cjk(&item.text))
        {
            unsafe { zeta_rime_shutdown(session.id) };
            bail!("Rime schema {schema_id} did not return Chinese candidates");
        }
        Ok(Self {
            _runtime: runtime,
            session: Mutex::new(session),
            schema: schema_id.to_string(),
            character_cache: Mutex::default(),
            bigrams: std::fs::read_to_string(shared_data_dir.join("cn_dicts/base.dict.yaml"))
                .ok()
                .map(|data| Arc::new(PinyinBigrams::from_dictionary(&data))),
        })
    }

    fn learning_session(&self) -> Result<std::sync::MutexGuard<'_, Session>> {
        let guard = self
            .session
            .lock()
            .map_err(|_| anyhow::anyhow!("Rime session poisoned"))?;
        anyhow::ensure!(
            guard.id != 0 && guard.profile.is_some(),
            "private Rime learning unavailable"
        );
        Ok(guard)
    }

    /// Inspect the deployed schema, including the loaded grammar module.
    pub fn wanxiang_configured(&self) -> bool {
        let Ok(_session) = self.session.lock() else {
            return false;
        };
        // SAFETY: this engine owns the initialized runtime for the entire call.
        self.schema == "rime_ice" && unsafe { zeta_rime_wanxiang_configured() != 0 }
    }

    pub fn schema(&self) -> &str {
        &self.schema
    }
}

impl Drop for RimePinyinEngine {
    fn drop(&mut self) {
        let session = self.session.get_mut().unwrap_or_else(|e| e.into_inner());
        unsafe { zeta_rime_shutdown(session.id) };
    }
}

impl PinyinEngine for RimePinyinEngine {
    fn supports_word_learning(&self) -> bool {
        self.learning_session().is_ok()
    }

    fn learn_word(&self, syllables: &[&str], text: &str) -> Result<bool> {
        self.learning_session()?.learn(syllables, text)
    }

    fn forget_word(&self, syllables: &[&str], text: &str) -> Result<bool> {
        self.learning_session()?.forget(syllables, text)
    }

    fn clear_learned_words(&self) -> Result<()> {
        self.learning_session()?.clear()
    }

    fn bigrams(&self) -> Option<Arc<PinyinBigrams>> {
        self.bigrams.clone()
    }

    fn query_words(&self, syllables: &[&str]) -> Vec<String> {
        let Ok(session) = self.session.lock() else {
            return Vec::new();
        };
        // Respect explicit boundaries (xi'an vs xian). Keep partial candidates
        // intact instead of synthesizing a completion as automatic decoding does.
        query_raw(&session, &syllables.join("'"), 36)
            .into_iter()
            .filter(|item| {
                let count = item.text.chars().count();
                if !(2..=syllables.len()).contains(&count) || !is_pure_cjk(&item.text) {
                    return false;
                }
                let tail = item.remaining.as_deref().unwrap_or_default();
                tail.chars()
                    .filter(char::is_ascii_alphabetic)
                    .eq(syllables[count..].iter().flat_map(|s| s.chars()))
            })
            .map(|item| item.text)
            .collect()
    }

    fn query_characters(&self, syllable: &str) -> Vec<char> {
        if !zeta_core::lexicon::is_pinyin_syllable(syllable) {
            return Vec::new();
        }
        if let Ok(cache) = self.character_cache.lock()
            && let Some(chars) = cache.get(syllable)
        {
            return chars.clone();
        }
        let Ok(session) = self.session.lock() else {
            return Vec::new();
        };
        // Do not complete partial prefixes or mix in predicted phrases.
        let items = query_raw(&session, syllable, CHARACTER_SCAN_LIMIT);
        drop(session);
        let chars = unique_characters(
            items
                .into_iter()
                .filter(|item| item.remaining.is_none())
                .map(|item| item.text),
        );
        if !chars.is_empty()
            && let Ok(mut cache) = self.character_cache.lock()
        {
            cache.insert(syllable.to_owned(), chars.clone());
        }
        chars
    }

    fn query(&self, raw_pinyin: &str, limit: usize) -> Vec<PinyinCandidate> {
        if raw_pinyin.is_empty() || limit == 0 {
            return Vec::new();
        }
        let Ok(guard) = self.session.lock() else {
            return Vec::new();
        };
        let session = &*guard;
        if session.id == 0 {
            return Vec::new();
        }

        // On incomplete long compositions each unconsumed tail otherwise
        // causes another full decode, even before the next key arrives.
        let short_scan = raw_pinyin.len() >= 12
            && limit == 9
            && !zeta_core::lexicon::is_valid_full_pinyin_sequence(raw_pinyin);
        let scan_limit = if limit <= 1 {
            1
        } else if short_scan {
            limit + 2
        } else {
            (limit + 14).min(48)
        };
        let raw_items = query_raw(session, raw_pinyin, scan_limit);
        if raw_items.is_empty() {
            return Vec::new();
        }

        // Fast path for single-candidate lookups (e.g. mixed-DP pinyin segments)
        if limit <= 1 {
            let first = &raw_items[0];
            let text = if let Some(ref rem) = first.remaining {
                let tail_items = query_raw(session, rem, 2);
                if let Some(tail) = tail_items
                    .into_iter()
                    .find(|t| t.remaining.is_none() && has_cjk(&t.text))
                {
                    format!("{}{}", first.text, tail.text)
                } else {
                    return Vec::new();
                }
            } else {
                first.text.clone()
            };
            return vec![PinyinCandidate {
                text,
                comment: first.comment.clone(),
                score: 0.95,
            }];
        }

        // Collect up to 4 distinct unconsumed pinyin tails (`text_after_selection`) so partial-prefix
        // Rime candidates (e.g. `一键` + `chehui` inside `yijianchehui`) are ALWAYS completed into
        // full-input phrases (`一键撤回`), never emitted as truncated prefixes!
        let mut unique_tails: Vec<String> = Vec::new();
        for item in &raw_items {
            if let Some(ref rem) = item.remaining {
                if !unique_tails.contains(rem) {
                    unique_tails.push(rem.clone());
                    if short_scan || unique_tails.len() >= 4 {
                        break;
                    }
                }
            }
        }

        let mut tail_completions: HashMap<String, Vec<String>> = HashMap::new();
        for tail in &unique_tails {
            let sub = query_raw(session, tail, 6);
            let mut full_cjk = Vec::new();
            for s in sub {
                if s.remaining.is_none()
                    && has_cjk(&s.text)
                    && !is_emoji_or_symbol_only(&s.text)
                    && !full_cjk.contains(&s.text)
                {
                    full_cjk.push(s.text);
                }
            }
            if !full_cjk.is_empty() {
                tail_completions.insert(tail.clone(), full_cjk);
            }
        }

        let top_text = if raw_items[0].remaining.is_none() {
            raw_items[0].text.as_str()
        } else {
            ""
        };
        let top_cjk_len = if is_pure_cjk(top_text) {
            top_text.chars().count()
        } else {
            0
        };

        let mut primary: Vec<(String, Option<String>)> = Vec::new();
        let mut deferred: Vec<(String, Option<String>)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut primary_split: Option<(String, String)> = None;

        for (idx, item) in raw_items.iter().enumerate() {
            if let Some(ref rem) = item.remaining {
                // Skip emoji/symbol-only partial prefixes (prevents `🈚️赶方案`, `🪽验证`)
                if !has_cjk(&item.text) {
                    continue;
                }
                if primary_split.is_none()
                    && !top_text.is_empty()
                    && top_text.starts_with(&item.text)
                {
                    primary_split = Some((item.text.clone(), rem.clone()));
                }
                if let Some(best_tail) = tail_completions.get(rem).and_then(|v| v.first()) {
                    let combined = format!("{}{}", item.text, best_tail);
                    if seen.insert(combined.clone()) {
                        primary.push((combined, None));
                    }
                }
            } else {
                let text = item.text.clone();
                if idx == 0 {
                    if seen.insert(text.clone()) {
                        primary.push((text, item.comment.clone()));
                    }
                    continue;
                }
                let chars = text.chars().count();
                let is_long_completion = top_cjk_len >= 2
                    && is_pure_cjk(&text)
                    && chars > top_cjk_len + 1
                    && chars != raw_pinyin.len();
                if is_emoji_or_symbol_only(&text) || is_long_completion {
                    deferred.push((text, item.comment.clone()));
                } else if seen.insert(text.clone()) {
                    primary.push((text, item.comment.clone()));
                }
            }
        }

        // Synthesize tail-half homophones for the primary split (e.g. `予以` + `严正` for `yuyiyanzheng`)
        if let Some((prefix, tail)) = primary_split {
            if let Some(tails) = tail_completions.get(&tail) {
                for alt_tail in tails.iter().skip(1).take(3) {
                    let combined = format!("{prefix}{alt_tail}");
                    if seen.insert(combined.clone()) {
                        primary.push((combined, None));
                    }
                }
            }
        }

        for (text, comment) in deferred {
            if primary.len() >= limit {
                break;
            }
            if seen.insert(text.clone()) {
                primary.push((text, comment));
            }
        }

        primary
            .into_iter()
            .take(limit)
            .enumerate()
            .map(|(idx, (text, comment))| {
                let score = if idx < 6 {
                    0.95 - idx as f32 * 0.03
                } else {
                    (0.77 - (idx - 6) as f32 * 0.015).max(0.15)
                };
                PinyinCandidate {
                    text,
                    comment,
                    score,
                }
            })
            .collect()
    }

    fn name(&self) -> &'static str {
        "librime"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn rime_decodes_real_pinyin() {
        let shared = PathBuf::from("/usr/share/rime-data");
        if !shared.join("pinyin_simp.schema.yaml").exists() {
            return;
        }
        let user = tempfile::tempdir().unwrap();
        assert!(RimePinyinEngine::new_with_learning(&shared, user.path(), "pinyin_simp").is_err());
        let engine = RimePinyinEngine::new(&shared, user.path(), "pinyin_simp").unwrap();

        assert!(!engine.supports_word_learning());
        assert!(engine.learn_word(&["lin", "yu", "mo"], "林钰墨").is_err());
        assert!(engine.forget_word(&["lin", "yu", "mo"], "林钰墨").is_err());
        assert!(engine.clear_learned_words().is_err());
        let cands = engine.query("dayin", 5);
        assert!(
            cands.iter().any(|c| c.text == "打印"),
            "expected 打印 in {cands:?}"
        );

        let cands2 = engine.query("nihao", 5);
        assert!(
            cands2.iter().any(|c| c.text == "你好"),
            "expected 你好 in {cands2:?}"
        );
        assert!(
            !cands2.iter().any(|c| c.text == "你"),
            "must NOT return partial single-char prefix `你` for `nihao`: {cands2:?}"
        );

        let cands3 = engine.query("yijianchehui", 15);
        assert!(
            !cands3.iter().any(|c| c.text == "意见" || c.text == "一键"),
            "must NOT return truncated 2-char prefixes for `yijianchehui`: {cands3:?}"
        );
        assert!(
            cands3.iter().all(|c| c.text.chars().count() >= 4),
            "all candidates for `yijianchehui` must cover full 4-char input: {cands3:?}"
        );

        let words = engine.query_words(&["ni", "hao", "ma"]);
        assert!(words.iter().any(|word| word == "你好"), "{words:?}");
        assert!(words.iter().any(|word| word == "你好吗"), "{words:?}");
        let characters = engine.query_characters("yu");
        assert!(characters.len() > 48, "expected deep character results");
        assert_eq!(
            characters.iter().collect::<HashSet<_>>().len(),
            characters.len()
        );
        assert!(engine.query_characters("nihao").is_empty());
        assert_eq!(engine.query_characters("yu"), characters);
        assert_eq!(engine.character_cache.lock().unwrap().len(), 1);
    }
}
