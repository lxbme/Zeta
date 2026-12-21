//! The daemon owns durable words. Rime sees only a disposable projection
//! rebuilt from confirmed picks, never a copy of the user's LevelDB.
use super::is_pure_cjk;
use anyhow::ensure;
use anyhow::{Context, Result};
use libc::{c_char, c_int};
use std::ffi::CString;
use std::sync::atomic::{AtomicBool, Ordering};
use tempfile::TempDir;

// Keep any crash residue private and prefer the per-login runtime directory.
// Never reopen an old directory, even after an interrupted shutdown.
pub(super) fn private_profile() -> Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("zeta-rime-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
            && std::path::Path::new(&runtime).is_absolute()
            && let Ok(dir) = builder.tempdir_in(runtime)
        {
            return Ok(dir);
        }
    }
    Ok(builder.tempdir()?)
}

unsafe extern "C" {
    fn zeta_rime_projection(name: *const c_char) -> usize;
    fn zeta_rime_destroy(session: usize);
    fn zeta_rime_learn(
        name: *const c_char,
        reading: *const c_char,
        text: *const c_char,
        characters: *const *const c_char,
        count: usize,
    ) -> c_int;
}

// setup/initialize/finalize and the schema cache are process-global. A
// second engine must not silently redirect a learning session to another DB.
static IN_USE: AtomicBool = AtomicBool::new(false);

pub(super) struct Runtime;
impl Runtime {
    pub fn acquire() -> Result<Self> {
        ensure!(
            !IN_USE.swap(true, Ordering::AcqRel),
            "librime already active"
        );
        Ok(Self)
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        IN_USE.store(false, Ordering::Release);
    }
}

#[derive(PartialEq)]
struct Word {
    reading: String,
    text: String,
}

impl Word {
    fn new(syllables: &[&str], text: &str) -> Result<Self> {
        ensure!(
            (2..=8).contains(&syllables.len())
                && syllables
                    .iter()
                    .all(|s| zeta_core::lexicon::is_pinyin_syllable(s))
                && text.chars().count() == syllables.len()
                && is_pure_cjk(text),
            "expected a full reading for each selected Han character"
        );
        Ok(Self {
            reading: syllables.join("'"),
            text: text.to_owned(),
        })
    }

    fn replay(&self, name: &std::ffi::CStr) -> Result<()> {
        let reading = CString::new(self.reading.as_str())?;
        let text = CString::new(self.text.as_str())?;
        let chars = self
            .text
            .chars()
            .map(|c| CString::new(c.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let ptrs: Vec<_> = chars.iter().map(|c| c.as_ptr()).collect();
        ensure!(
            unsafe {
                zeta_rime_learn(
                    name.as_ptr(),
                    reading.as_ptr(),
                    text.as_ptr(),
                    ptrs.as_ptr(),
                    ptrs.len(),
                )
            } == 1,
            "Rime could not reproduce the confirmed character choices"
        );
        Ok(())
    }
}

pub(super) struct Session {
    pub id: usize,
    pub profile: Option<TempDir>,
    words: Vec<Word>,
    dictionary: Option<TempDir>,
    name: CString,
}

impl Session {
    pub fn new(id: usize, profile: Option<TempDir>) -> Self {
        Self {
            id,
            profile,
            words: Vec::new(),
            dictionary: None,
            name: c"initial".to_owned(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(dir) = &self.profile {
            ensure!(
                dir.path().join("initial.userdb").is_dir(),
                "private Rime dictionary unavailable"
            );
        }
        Ok(())
    }

    pub fn learn(&mut self, syllables: &[&str], text: &str) -> Result<bool> {
        let word = Word::new(syllables, text)?;
        if self.words.contains(&word) {
            return Ok(false);
        }
        if let Err(err) = word.replay(&self.name) {
            // Selection of the last character can commit before get_commit.
            // Never keep a session with a potentially unverified contribution.
            if let Err(rollback) = self.rebuild(|_| true) {
                unsafe { zeta_rime_destroy(self.id) };
                self.id = 0;
                return Err(rollback.context("private Rime replay failed during rollback"));
            }
            return Err(err);
        }
        self.words.push(word);
        Ok(true)
    }

    pub fn forget(&mut self, syllables: &[&str], text: &str) -> Result<bool> {
        let word = Word::new(syllables, text)?;
        let Some(index) = self.words.iter().position(|w| w == &word) else {
            return Ok(false);
        };
        self.rebuild(|i| i != index)?;
        self.words.remove(index);
        Ok(true)
    }

    pub fn clear(&mut self) -> Result<()> {
        self.rebuild(|_| false)?;
        self.words.clear();
        Ok(())
    }

    // Never delete by candidate index. It can refer to a base phrase or to
    // another pronunciation. Build the replacement before retiring the old one.
    fn rebuild(&mut self, keep: impl Fn(usize) -> bool) -> Result<()> {
        let root = self
            .profile
            .as_ref()
            .context("missing Rime profile")?
            .path();
        let next = tempfile::tempdir_in(root)?;
        let dir = next
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .context("invalid Rime scratch directory")?;
        let c_name = CString::new(format!("{dir}/words"))?;
        let id = unsafe { zeta_rime_projection(c_name.as_ptr()) };
        ensure!(id != 0, "failed to create private Rime projection");
        let result = (|| {
            ensure!(
                next.path().join("words.userdb").is_dir(),
                "private Rime dictionary unavailable"
            );
            for (i, word) in self.words.iter().enumerate() {
                if !keep(i) {
                    continue;
                }
                word.replay(&c_name)?;
            }
            Ok(())
        })();
        if let Err(err) = result {
            unsafe { zeta_rime_destroy(id) };
            return Err(err);
        }
        unsafe { zeta_rime_destroy(self.id) };
        self.id = id;
        self.name = c_name;
        if self.dictionary.replace(next).is_none() {
            // The first projection lives directly in the scratch profile.
            let _ = std::fs::remove_dir_all(root.join("initial.userdb"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restrict_manual_learning_to_full_word_readings() {
        for (syllables, text) in [
            (&["lin"][..], "林"),
            (&["lin", "y", "mo"], "林钰墨"),
            (&["lin", "yu", "mo"], "林X墨"),
            (&["lin", "yu", "mo"], "林钰"),
            (&["lin", "yu'mo"], "林钰"),
            (&["lin"; 9], "林林林林林林林林林"),
        ] {
            assert!(Word::new(syllables, text).is_err());
        }
        assert!(Word::new(&["xi", "an"], "西安").unwrap().reading == "xi'an");
        assert!(
            Word::new(&["chong", "qing"], "重庆").unwrap()
                != Word::new(&["zhong", "qing"], "重庆").unwrap()
        );
    }

    #[test]
    fn disposable_profiles_are_distinct_and_private() {
        let a = private_profile().unwrap();
        let b = private_profile().unwrap();
        assert_ne!(a.path(), b.path());
        let path = a.path().to_owned();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
        drop(a);
        assert!(!path.exists());
    }
}
