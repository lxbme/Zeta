//! Shared contract between the unelevated setup UI and the installed launcher.
pub fn is_install_folder(input: &str) -> bool {
    let bytes = input.as_bytes();
    bytes.len() > 3
        && input.encode_utf16().count() <= 155
        && bytes[0].is_ascii_alphabetic()
        && bytes[1..3] == *b":\\"
        && !input[3..].contains([':', '*', '?', '"', '<', '>', '|', '/', '%', '{', '}'])
        && !input.chars().any(char::is_control)
        && input[3..].split('\\').all(|s| {
            let name = s.split('.').next().unwrap().trim_end().to_ascii_uppercase();
            !s.is_empty()
                && !s.ends_with(['.', ' '])
                && !matches!(
                    name.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !(name.len() == 4
                    && name.as_bytes()[3].is_ascii_digit()
                    && (name.starts_with("LPT") || name.starts_with("COM")))
        })
}

#[cfg(windows)]
pub mod windows;

/// A reboot can finish deleting a locked DLL after Inno's directory cleanup.
/// Accept an empty TSF parent, never an arbitrary tree or a junction. The
/// caller must verify ownership and ACLs before reusing an installation.
pub fn reusable_directory(dir: &std::path::Path) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        if !metadata.is_dir() || metadata.is_symlink() {
            return Ok(false);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Ok(false);
            }
        }
        if entry.file_name() != "assets"
            && (entry.file_name() != "tsf" || std::fs::read_dir(entry.path())?.next().is_some())
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{is_install_folder, reusable_directory};

    #[test]
    fn reinstall_after_delayed_tsf_removal_keeps_downloads_and_rejects_foreign_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("assets/me/models")).unwrap();
        std::fs::create_dir(root.join("tsf")).unwrap();
        assert!(reusable_directory(root).unwrap());
        std::fs::write(root.join("tsf/zeta_tsf.dll"), b"pending deletion").unwrap();
        assert!(!reusable_directory(root).unwrap());
        std::fs::remove_dir_all(root.join("tsf")).unwrap();
        std::fs::write(root.join("unknown"), b"personal").unwrap();
        assert!(!reusable_directory(root).unwrap());
    }

    #[test]
    fn accepts_local_folders_including_chinese() {
        for path in [r"C:\Program Files\Zeta", r"d:\输入法\Zeta", r"E:\Zeta"] {
            assert!(is_install_folder(path), "{path}");
        }
    }

    #[test]
    fn rejects_invalid_or_ambiguous_paths() {
        for path in [
            "",
            "Zeta",
            r"C:\CON.txt",
            r"D:\com1",
            r"C:\%TEMP%\Zeta",
            r"C:\{app}\Zeta",
            r"C:\",
            r"C:Zeta",
            r"1:\Zeta",
            r"中文\Zeta",
            r"C:\..\Zeta",
            r"C:\.\Zeta",
            r"C:\\Zeta",
            r"D:\Zeta ",
            r"C:\dir.\Zeta",
            r"Z:\*a",
            r"C:\Zeta:config",
            "C:\\a\nz",
        ] {
            assert!(!is_install_folder(path), "{path}");
        }
    }
}
