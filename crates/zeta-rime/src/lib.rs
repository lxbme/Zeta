use std::ffi::{CStr, CString};
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use libc::{c_char, c_int};
use zeta_core::{PinyinCandidate, PinyinEngine};

#[repr(C)]
struct ZetaRimeCandidate {
    text: *mut c_char,
    comment: *mut c_char,
}

unsafe extern "C" {
    fn zeta_rime_init(
        shared_data_dir: *const c_char,
        user_data_dir: *const c_char,
        schema_id: *const c_char,
        out_session: *mut usize,
    ) -> c_int;

    fn zeta_rime_query(
        session: usize,
        raw_pinyin: *const c_char,
        max_results: c_int,
        out_buf: *mut ZetaRimeCandidate,
    ) -> c_int;

    fn zeta_rime_free_candidates(buf: *mut ZetaRimeCandidate, count: c_int);

    fn zeta_rime_shutdown(session: usize);
}

/// Cross-platform `PinyinEngine` backed by `librime` via pure C ABI.
pub struct RimePinyinEngine {
    session: Mutex<usize>,
    schema: String,
}

// librime session access is serialized through `self.session: Mutex<usize>`.
unsafe impl Send for RimePinyinEngine {}
unsafe impl Sync for RimePinyinEngine {}

impl RimePinyinEngine {
    pub fn new(shared_data_dir: &Path, user_data_dir: &Path, schema_id: &str) -> Result<Self> {
        if !shared_data_dir.exists() {
            bail!(
                "librime shared data directory does not exist: {}",
                shared_data_dir.display()
            );
        }
        std::fs::create_dir_all(user_data_dir).with_context(|| {
            format!(
                "creating rime user data directory {}",
                user_data_dir.display()
            )
        })?;

        // Ensure default.custom.yaml activates the configured schema cleanly
        let custom_yaml = user_data_dir.join("default.custom.yaml");
        if !custom_yaml.exists() {
            let content = format!(
                "patch:\n  schema_list:\n    - schema: {schema_id}\n  menu/page_size: 8\n"
            );
            std::fs::write(&custom_yaml, content)?;
        }

        let shared_c = CString::new(shared_data_dir.to_string_lossy().as_ref())?;
        let user_c = CString::new(user_data_dir.to_string_lossy().as_ref())?;
        let schema_c = CString::new(schema_id)?;
        let mut session: usize = 0;

        let rc = unsafe {
            zeta_rime_init(
                shared_c.as_ptr(),
                user_c.as_ptr(),
                schema_c.as_ptr(),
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

        Ok(Self {
            session: Mutex::new(session),
            schema: schema_id.to_string(),
        })
    }

    pub fn schema(&self) -> &str {
        &self.schema
    }
}

impl Drop for RimePinyinEngine {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.session.lock() {
            let s = *guard;
            *guard = 0;
            if s != 0 {
                unsafe { zeta_rime_shutdown(s) };
            }
        }
    }
}

impl PinyinEngine for RimePinyinEngine {
    fn query(&self, raw_pinyin: &str, limit: usize) -> Vec<PinyinCandidate> {
        if raw_pinyin.is_empty() || limit == 0 {
            return Vec::new();
        }
        let Ok(c_input) = CString::new(raw_pinyin) else {
            return Vec::new();
        };
        let Ok(guard) = self.session.lock() else {
            return Vec::new();
        };
        let session = *guard;
        if session == 0 {
            return Vec::new();
        }

        let max = limit.min(36);
        let mut buf: Vec<ZetaRimeCandidate> = (0..max)
            .map(|_| ZetaRimeCandidate {
                text: std::ptr::null_mut(),
                comment: std::ptr::null_mut(),
            })
            .collect();

        let count = unsafe {
            zeta_rime_query(session, c_input.as_ptr(), max as c_int, buf.as_mut_ptr())
        };
        if count <= 0 {
            return Vec::new();
        }

        let mut results = Vec::with_capacity(count as usize);
        for (idx, item) in buf.iter().take(count as usize).enumerate() {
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
            let score = if idx < 6 {
                0.95 - idx as f32 * 0.03
            } else {
                (0.77 - (idx - 6) as f32 * 0.015).max(0.15)
            };
            results.push(PinyinCandidate {
                text,
                comment,
                score,
            });
        }

        unsafe {
            zeta_rime_free_candidates(buf.as_mut_ptr(), count);
        }

        results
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
        if !shared.exists() {
            return;
        }
        let user = std::env::temp_dir().join("zeta-rime-unit-test");
        let _ = std::fs::remove_dir_all(&user);
        let engine = RimePinyinEngine::new(&shared, &user, "pinyin_simp").unwrap();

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

        let _ = std::fs::remove_dir_all(&user);
    }
}
