//! Download destinations are separate from per-user settings and history.
use std::path::{Path, PathBuf};

pub(crate) fn install_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::current_exe().ok()?.parent().map(Path::to_owned);
    }
    None
}

pub(crate) fn data_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("zeta"))
}

pub(crate) fn destination(folder: &str, temp_name: &str) -> PathBuf {
    install_dir()
        .or_else(data_dir)
        .map(|mut dir| {
            dir.extend(Path::new(folder));
            dir
        })
        .unwrap_or_else(|| std::env::temp_dir().join(temp_name))
}

pub(crate) fn managed_relative(path: &Path) -> bool {
    ["rime-ice", "rime-data", "models", "runtime"]
        .iter()
        .any(|dir| path.starts_with(dir))
}

/// Search old Windows installations only when reading an existing file.
/// A partial migration must not send subsequent downloads back to AppData.
pub(crate) fn existing_or_default(preferred: PathBuf) -> PathBuf {
    if cfg!(windows)
        && !preferred.is_file()
        && let Some(root) = install_dir()
        && let Ok(relative) = preferred.strip_prefix(root)
        && let Some(old) = data_dir().map(|p| p.join(relative))
        && old.is_file()
    {
        return old;
    }
    preferred
}
