//! Keep the release CRT next to llama-server, without a machine-wide installer.
use super::*;

// Microsoft Visual Studio 17.14, Microsoft.VC.14.44.17.14.CRT.Redist.*.base.
// Pin both the package and the release directory. The same VSIX also contains
// debug and unrelated components, which must never be installed.
const REQUIRED: &[&str] = &["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"];

#[cfg(windows)]
impl ManagedAssetInstaller {
    pub(super) async fn prepare_windows_runtime(&self, bin: &Path, scratch: &Path) -> Result<()> {
        if !REQUIRED.iter().all(|name| bin.join(name).is_file()) {
            let (arch, digest) = match std::env::consts::ARCH {
                "x86_64" => (
                    "x64",
                    "4aaf54db0bfc9435f7c3660e1a00237a4b556042bfeea64bde44c2e0194e6ee5",
                ),
                "aarch64" => (
                    "arm64",
                    "fc8f37250188509818258582758a3b704810c77b6d25845486d583ea99d9aa1f",
                ),
                arch => bail!("unsupported Windows architecture: {arch}"),
            };
            let url = format!(
                "https://download.visualstudio.microsoft.com/download/pr/45d3b8dd-bced-4b37-9974-142f748d710c/{digest}/Microsoft.VC.14.44.17.14.CRT.Redist.{}.base.vsix",
                arch.to_ascii_uppercase()
            );
            let package = scratch.join("vc-runtime.vsix");
            self.stream_download(
                &url,
                &package,
                "正在下载 Microsoft Visual C++ 运行库…",
                Some(digest),
            )
            .await
            .context("下载 Microsoft Visual C++ 运行库失败")?;
            let destination = bin.to_owned();
            tokio::task::spawn_blocking(move || extract_crt(&package, &destination, arch))
                .await??;
        }

        // Check the staged install before replacing a known-good runtime.
        self.update_task("extracting", "正在验证 llama-server…", 0, 0, None)
            .await;
        let mut command = tokio::process::Command::new(bin.join("llama-server.exe"));
        command
            .arg("--version")
            .current_dir(bin)
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(15), command.output())
            .await
            .context("llama-server 启动验证超时")?
            .context("无法运行 llama-server")?;
        if !output.status.success() {
            bail!(
                "llama-server 启动验证失败（{}）{}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    }
}

fn extract_crt(package: &Path, bin: &Path, arch: &str) -> Result<()> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(package)?)?;
    let prefix = format!("Contents/VC/Redist/MSVC/14.44.35112/{arch}/Microsoft.VC143.CRT/");
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let Some(name) = entry.name().strip_prefix(&prefix) else {
            continue;
        };
        if !name.ends_with(".dll") || name.contains(['/', '\\', ':']) {
            continue;
        }
        let path = bin.join(name);
        if !path.exists() {
            let mut file = std::fs::File::create_new(path)?;
            std::io::copy(&mut entry, &mut file)?;
        }
    }
    for name in REQUIRED {
        anyhow::ensure!(bin.join(name).is_file(), "运行库缺少 {name}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn only_selected_release_dlls_are_installed() {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("crt.vsix");
        let mut archive = zip::ZipWriter::new(std::fs::File::create(&package).unwrap());
        for (dir, file) in [
            ("x64/Microsoft.VC143.CRT", "vcruntime140.dll"),
            ("x64/Microsoft.VC143.CRT", "msvcp140.dll"),
            ("x64/Microsoft.VC143.CRT", "vcruntime140_1.dll"),
            ("x64/Microsoft.VC143.CRT", "other.exe"),
            ("x64/Microsoft.VC143.CRT", "nested/skip.dll"),
            (
                "debug_nonredist/x64/Microsoft.VC143.DebugCRT",
                "msvcp140d.dll",
            ),
            ("arm64/Microsoft.VC143.CRT", "arm.dll"),
        ] {
            archive
                .start_file(
                    format!("Contents/VC/Redist/MSVC/14.44.35112/{dir}/{file}"),
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            archive.write_all(b"test").unwrap();
        }
        archive.finish().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        extract_crt(&package, &bin, "x64").unwrap();
        assert_eq!(std::fs::read_dir(&bin).unwrap().count(), REQUIRED.len());
        std::fs::remove_file(bin.join("msvcp140.dll")).unwrap();
        assert!(extract_crt(&package, &bin, "missing").is_err());
    }
}
