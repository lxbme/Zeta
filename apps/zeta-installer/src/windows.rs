use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::OsStr,
    fs, io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command},
};
use windows_sys::Win32::{
    Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    System::{Diagnostics::ToolHelp::*, Threading::*},
};
use winreg::{RegKey, enums::*};

pub fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain(Some(0)).collect()
}

pub fn installed_dir() -> Option<PathBuf> {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"Software\Zeta")
        .ok()?
        .get_value::<String, _>("InstallDir")
        .ok()
        .map(PathBuf::from)
}

pub fn registered_dll() -> Option<PathBuf> {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(
            r"SOFTWARE\Classes\CLSID\{C7467881-C6B9-4A50-93A0-A6EE038782EB}\InprocServer32",
        )
        .ok()?
        .get_value::<String, _>("")
        .ok()
        .map(PathBuf::from)
}

pub fn enable_profile(enable: bool) -> Result<()> {
    use windows_sys::Win32::{Foundation::FreeLibrary, System::LibraryLoader::*};
    let id =
        wide("0804:{C7467881-C6B9-4A50-93A0-A6EE038782EB}{93E89F6D-3E93-4F10-9A3A-128AB3F1592F}");
    // The Windows SDK does not provide an import library for InstallLayoutOrTip.
    // Resolve only the system copy and keep it loaded for the duration of the call.
    type LayoutFn = unsafe extern "system" fn(*const u16, u32) -> i32;
    let ok = unsafe {
        let module = LoadLibraryExW(
            wide("input.dll").as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        ensure!(!module.is_null(), "无法打开 Windows 输入法组件");
        let result =
            GetProcAddress(module, c"InstallLayoutOrTip".as_ptr().cast()).is_some_and(|entry| {
                let install: LayoutFn = std::mem::transmute(entry);
                install(id.as_ptr(), u32::from(!enable)) != 0
            });
        FreeLibrary(module);
        result
    };
    ensure!(ok, "无法更新当前用户的 Windows 输入法列表");
    Ok(())
}

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
fn login_command(dir: &Path) -> String {
    format!(r#""{}" --start"#, dir.join("zeta-host.exe").display())
}

pub fn starts_on_login(dir: &Path) -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN)
        .and_then(|k| k.get_value::<String, _>("Zeta"))
        .is_ok_and(|value| value == login_command(dir))
}

pub fn set_login(dir: &Path, enable: bool) -> Result<()> {
    let (run, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN)?;
    if enable {
        ensure!(
            run.get_raw_value("Zeta").is_err() || starts_on_login(dir),
            "已有同名的登录启动项"
        );
        run.set_value("Zeta", &login_command(dir))?;
    } else if starts_on_login(dir) {
        run.delete_value("Zeta")?;
    }
    Ok(())
}

pub fn shortcut_path() -> Option<PathBuf> {
    dirs::desktop_dir().map(|p| p.join("Zeta 控制中心.lnk"))
}

pub fn set_shortcut(dir: &Path, enabled: bool) -> Result<()> {
    use windows::{
        Win32::{
            System::Com::*,
            UI::Shell::{IShellLinkW, ShellLink},
        },
        core::{HSTRING, Interface, w},
    };
    let Some(path) = shortcut_path() else {
        ensure!(!enabled, "找不到当前用户桌面");
        return Ok(());
    };
    if !enabled && !path.exists() {
        return Ok(());
    }
    // Never overwrite or remove a same-named shortcut created by someone else.
    let marker = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(r"Software\Zeta")?
        .0;
    if path.exists() {
        if marker.get_value::<String, _>("Shortcut").ok().as_deref() != Some(&dir.to_string_lossy())
        {
            ensure!(!enabled, "桌面已有同名快捷方式，请先重命名");
            return Ok(());
        }
        if !enabled {
            fs::remove_file(path)?;
            marker.delete_value("Shortcut")?;
        }
        return Ok(());
    }
    // The setup worker owns this COM apartment.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| -> windows::core::Result<()> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(dir.join("zeta-host.exe").as_os_str()))?;
            link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
            link.SetArguments(w!("--control"))?;
            link.cast::<IPersistFile>()?
                .Save(&HSTRING::from(path.as_os_str()), true)
        })();
        CoUninitialize();
        result?;
    }
    marker.set_value("Shortcut", &dir.to_string_lossy().as_ref())?;
    Ok(())
}

pub fn launch(dir: &Path, exe: &str) -> io::Result<Child> {
    Command::new(dir.join(exe))
        .current_dir(dir)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
}

/// Do not mistake a working development daemon or stale pipe for the newly
/// installed build. An existing server must belong to this installation.
pub fn verify_server(dir: &Path, endpoint: &Path) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::{
        Storage::FileSystem::SECURITY_IDENTIFICATION, System::Pipes::GetNamedPipeServerProcessId,
    };
    let pipe = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(endpoint)?;
    let mut pid = 0;
    ensure!(
        unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } != 0
            && processes(&dir.join("zeta-daemon.exe"))?
                .iter()
                .any(|(id, _)| *id == pid),
        "另一个 Zeta 输入服务正在运行，请先将它退出"
    );
    Ok(())
}

fn session(pid: u32) -> Option<u32> {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let mut id = 0;
    (unsafe { ProcessIdToSessionId(pid, &mut id) } != 0).then_some(id)
}

/// Check both the session and the full path before signalling a process.
pub fn processes(path: &Path) -> Result<Vec<(u32, OwnedHandle)>> {
    let mut found = Vec::new();
    let session_id = session(std::process::id()).context("无法识别当前会话")?;
    let name = wide(path.file_name().context("应用路径不完整")?);
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        ensure!(snap != INVALID_HANDLE_VALUE, "无法读取系统进程列表");
        let snap = OwnedHandle::from_raw_handle(snap);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap.as_raw_handle(), &mut entry);
        while ok != 0 {
            let pid = entry.th32ProcessID;
            if entry.szExeFile.starts_with(&name) && session(pid) == Some(session_id) {
                let h = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    0,
                    pid,
                );
                if !h.is_null() {
                    let h = OwnedHandle::from_raw_handle(h);
                    let mut buf = [0u16; 1024];
                    let mut n = buf.len() as u32;
                    if QueryFullProcessImageNameW(h.as_raw_handle(), 0, buf.as_mut_ptr(), &mut n)
                        != 0
                        && String::from_utf16_lossy(&buf[..n as usize])
                            .eq_ignore_ascii_case(&path.to_string_lossy())
                    {
                        found.push((pid, h));
                    }
                }
            }
            ok = Process32NextW(snap.as_raw_handle(), &mut entry);
        }
    }
    Ok(found)
}

pub fn start_daemon(dir: &Path) -> Result<Option<Child>> {
    if processes(&dir.join("zeta-daemon.exe"))?.is_empty() {
        return Ok(Some(
            launch(dir, "zeta-daemon.exe").context("无法启动输入服务")?,
        ));
    }
    Ok(None)
}

pub fn stop_daemon(dir: &Path) -> Result<()> {
    for (pid, proc) in processes(&dir.join("zeta-daemon.exe"))? {
        let name = wide(format!(r"Local\Zeta.Daemon.Stop.{pid}"));
        unsafe {
            let event = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
            if !event.is_null() {
                let event = OwnedHandle::from_raw_handle(event);
                SetEvent(event.as_raw_handle());
            }
            if WaitForSingleObject(proc.as_raw_handle(), 15000) != WAIT_OBJECT_0 {
                bail!("请退出正在使用的 Zeta 后重试");
            }
        }
    }
    Ok(())
}
