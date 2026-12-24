//! Download destinations are separate from per-user settings and history.
use std::path::{Path, PathBuf};

pub(crate) fn binary_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::current_exe().ok()?.parent().map(Path::to_owned);
    }
    None
}

/// An installed copy keeps downloads on the chosen drive, in a directory
/// writable only by the installing user. Portable copies retain their layout.
pub(crate) fn install_dir() -> Option<PathBuf> {
    let root = binary_dir()?;
    #[cfg(windows)]
    if root.join("zeta-host.exe").is_file() {
        return Some(root.join("assets").join(current_user_sid().ok()?));
    }
    Some(root)
}

#[cfg(windows)]
pub fn current_user_sid() -> std::io::Result<String> {
    use std::{io, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LocalFree},
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    // TOKEN_USER followed by the maximum Windows SID fits in this aligned buffer.
    let mut buffer = [0usize; 32];
    let mut length = 0;
    let mut token = ptr::null_mut();
    let mut text = ptr::null_mut();
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut length,
        );
        let error = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(error);
        }
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        Ok(sid)
    }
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

// Settings must still work after reinstalling on another drive. In particular,
// rime-data is bundled read-only while rime-ice holds downloaded versions.
pub(crate) fn map_settings_path(path: &mut PathBuf, binaries: &Path, downloads: &Path, save: bool) {
    for (name, root) in [
        ("rime-data", binaries),
        ("rime-ice", downloads),
        ("models", downloads),
        ("runtime", downloads),
    ] {
        if save {
            if let Ok(relative) = path.strip_prefix(root)
                && relative.starts_with(name)
            {
                *path = relative.to_owned();
                return;
            }
        } else if path.starts_with(name) {
            *path = root.join(&*path);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_and_user_downloads_relocate_independently() {
        let old = Path::new("first/Zeta");
        let new = Path::new("second/Zeta");
        for (stored, relative) in [
            ("rime-data", "rime-data"),
            ("assets/me/rime-ice/versions/dict", "rime-ice/versions/dict"),
            ("assets/me/models/test.gguf", "models/test.gguf"),
            ("assets/me/runtime/llama.cpp", "runtime/llama.cpp"),
        ] {
            let mut path = old.join(stored);
            map_settings_path(&mut path, old, &old.join("assets/me"), true);
            assert_eq!(path, Path::new(relative));
            map_settings_path(&mut path, new, &new.join("assets/me"), false);
            assert_eq!(path, new.join(stored));
        }
        let other = old.join("assets/someone-else/models/other.gguf");
        let mut path = other.clone();
        map_settings_path(&mut path, old, &old.join("assets/me"), true);
        assert_eq!(path, other);
    }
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
