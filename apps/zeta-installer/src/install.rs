//! The UI process never elevates. Wait for the embedded deployment program on
//! a worker, then apply the original user's settings and verify real IPC.
use super::Setup;
use anyhow::{Context, Result, bail, ensure};
use slint::{ComponentHandle, Weak};
use std::{
    env, fs, io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_CANCELLED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{GetCurrentThreadId, GetExitCodeProcess, WaitForSingleObject},
    UI::{Shell::*, WindowsAndMessaging::*},
};
use zeta_client::control::ControlClient;
use zeta_installer::{is_install_folder, windows::*};
use zeta_types::config::current_user_sid;

#[cfg(has_payload)]
const PAYLOAD: &[u8] = include_bytes!(env!("ZETA_SETUP_PAYLOAD"));
#[cfg(not(has_payload))]
const PAYLOAD: &[u8] = &[];

struct Install {
    ui: Weak<Setup>,
    dir: PathBuf,
    login: bool,
    shortcut: bool,
    deployed: Arc<AtomicBool>,
}

enum Outcome {
    Completed,
    Declined,
    ControlOpen,
}

pub fn connect(ui: &Setup) {
    if let Some(path) = installed_dir() {
        ui.set_repairing(true);
        ui.set_folder(path.to_string_lossy().into_owned().into());
        ui.set_autostart(starts_on_login(&path));
        ui.set_shortcut(shortcut_path().is_some_and(|p| p.is_file()));
    } else if let Some(path) = env::var_os("ProgramFiles") {
        ui.set_folder(
            PathBuf::from(path)
                .join("Zeta")
                .to_string_lossy()
                .into_owned()
                .into(),
        );
    }
    ui.on_open_control({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else {
                return false;
            };
            // The daemon and its dictionary were verified by Install::run.
            // Launch directly so a missing GUI leaves the user a retry action.
            let folder = ui.get_folder();
            let dir = Path::new(folder.as_str());
            let mut control = Command::new(dir.join("zeta-gui.exe"));
            if !ui.get_repairing() {
                control.arg("--onboarding");
            }
            if control.current_dir(dir).spawn().is_err() {
                ui.set_control_error("无法启动控制中心，请重试".into());
                return false;
            }
            true
        }
    });
    ui.on_install({
        let weak = ui.as_weak();
        let deployed = Arc::new(AtomicBool::new(false));
        move || {
            if let Some(ui) = weak.upgrade() {
                let job = Install {
                    ui: weak.clone(),
                    dir: PathBuf::from(ui.get_folder().as_str()),
                    login: ui.get_autostart(),
                    shortcut: ui.get_shortcut(),
                    deployed: deployed.clone(),
                };
                thread::spawn(move || {
                    let result = job.run();
                    let _ = job.ui.upgrade_in_event_loop(move |ui| match result {
                        Ok(Outcome::Completed) => ui.invoke_finish(),
                        Ok(Outcome::Declined) => ui.invoke_declined(),
                        Ok(Outcome::ControlOpen) => ui.invoke_control_open(),
                        Err(error) => ui.invoke_fail(error.to_string().into()),
                    });
                });
            }
        }
    });
}

impl Install {
    fn progress(&self, percent: i32, text: &'static str) {
        let _ = self
            .ui
            .upgrade_in_event_loop(move |ui| ui.invoke_report(percent, text.into()));
    }

    fn run(&self) -> Result<Outcome> {
        ensure!(
            is_install_folder(&self.dir.to_string_lossy()),
            "请选择有效的安装目录"
        );
        let sid = current_user_sid().context("无法确认当前 Windows 账户")?;
        if !self.deployed.load(Ordering::Acquire) {
            if !processes(&self.dir.join("zeta-gui.exe"))?.is_empty() {
                return Ok(Outcome::ControlOpen);
            }
            let restore = installed_dir().as_ref() == Some(&self.dir)
                && !processes(&self.dir.join("zeta-daemon.exe"))?.is_empty();
            match self.deploy(&sid) {
                Ok(false) => return Ok(Outcome::Declined),
                Err(error) => {
                    // Inno has finished rolling back. Restore the previous login
                    // session if maintenance stopped its input service.
                    if restore {
                        let _ = start_daemon(&self.dir);
                    }
                    return Err(error);
                }
                Ok(true) => {}
            }
            ensure!(
                installed_dir().as_ref() == Some(&self.dir)
                    && registered_dll()
                        .is_some_and(|dll| dll.starts_with(self.dir.join("tsf")) && dll.is_file()),
                "输入法注册未完成，请关闭正在使用 Zeta 的应用后重试"
            );
            self.deployed.store(true, Ordering::Release);
            // Lock the path for retries without turning a first install into
            // a repair (which would skip first-run setup).
            let _ = self.ui.upgrade_in_event_loop(|ui| ui.set_deployed(true));
        }
        self.progress(79, "检查资源目录");
        let assets = self.dir.join("assets").join(sid);
        tempfile::tempfile_in(&assets).context("无法写入当前用户的模型目录，请重新运行安装程序")?;
        self.progress(83, "启用 Windows 输入法");
        enable_profile(true)?;
        self.progress(86, "启动输入服务");
        let mut child = start_daemon(&self.dir)?;
        let endpoint =
            zeta_client::load_socket_path(None).context("无法读取 Zeta 配置，请检查配置文件")?;
        let client = ControlClient::new(endpoint.clone());
        let started = Instant::now();
        let mut reported = None;
        loop {
            let elapsed = started.elapsed().as_secs();
            if reported != Some(elapsed) {
                reported = Some(elapsed);
                let _ = self
                    .ui
                    .upgrade_in_event_loop(move |ui| ui.invoke_wait_for_dictionary(elapsed as i32));
            }
            if let Some(process) = &mut child
                && process.try_wait()?.is_some()
            {
                bail!("输入服务已退出，请检查 Zeta 配置后重试");
            }
            if let Ok(status) = client.get_assets() {
                verify_server(&self.dir, &endpoint)?;
                ensure!(
                    status.active_pinyin_engine == "librime" && status.rime_schema_ready,
                    "拼音引擎未能加载词库，请检查 Zeta 的词库配置后重试"
                );
                break;
            }
            ensure!(
                started.elapsed() < Duration::from_secs(150),
                "输入服务尚未就绪，请稍后重试"
            );
            thread::sleep(Duration::from_millis(300));
        }
        self.progress(97, "应用启动选项");
        set_login(&self.dir, self.login).context("无法保存登录时启动选项")?;
        set_shortcut(&self.dir, self.shortcut).context("无法更新控制中心桌面快捷方式")?;
        Ok(Outcome::Completed)
    }

    fn deploy(&self, sid: &str) -> Result<bool> {
        ensure!(
            !PAYLOAD.is_empty(),
            "未嵌入安装文件，请使用完整的 Zeta 安装包"
        );
        self.progress(1, "准备安装文件");
        let temp = tempfile::Builder::new()
            .prefix("Zeta-")
            .tempdir()
            .context("无法创建临时目录")?;
        let exe = temp.path().join("Zeta-Deploy.exe");
        fs::write(&exe, PAYLOAD).context("无法解压安装文件，请检查磁盘剩余空间")?;
        self.progress(3, "等待 Windows 授权");
        let verb = wide("runas");
        let file = wide(exe);
        let directory = wide(temp.path());
        const PROGRESS: u32 = WM_APP + 273;
        let mut msg = MSG::default();
        // Create the thread queue before the child can post its first update.
        let tid = unsafe {
            PeekMessageW(
                &mut msg,
                std::ptr::null_mut(),
                PROGRESS,
                PROGRESS,
                PM_NOREMOVE,
            );
            GetCurrentThreadId()
        };
        let args = wide(format!(
            r#"/VERYSILENT /SUPPRESSMSGBOXES /SP- /NORESTART /LOG /DIR="{}" /ZetaOwner={sid} /ZetaThread={tid}"#,
            self.dir.display()
        ));
        let mut request = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: verb.as_ptr(),
            lpFile: file.as_ptr(),
            lpParameters: args.as_ptr(),
            lpDirectory: directory.as_ptr(),
            nShow: SW_SHOWNORMAL,
            ..Default::default()
        };
        // All UTF-16 arguments live through ShellExecuteExW. Take ownership of
        // the process handle, retaining the private payload until it exits.
        let process = unsafe {
            if ShellExecuteExW(&mut request) == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(ERROR_CANCELLED as i32) {
                    return Ok(false);
                }
                return Err(error).context("无法启动安装程序，请检查 Windows 安全设置");
            }
            ensure!(!request.hProcess.is_null(), "无法获取安装进程");
            OwnedHandle::from_raw_handle(request.hProcess)
        };
        self.progress(4, "检查安装位置");
        let mut failure = 0;
        let mut code = 0;
        loop {
            let wait = unsafe { WaitForSingleObject(process.as_raw_handle(), 60) };
            while unsafe {
                PeekMessageW(
                    &mut msg,
                    std::ptr::null_mut(),
                    PROGRESS,
                    PROGRESS,
                    PM_REMOVE,
                )
            } != 0
            {
                let p = msg.lParam as i32;
                match msg.wParam {
                    1 => self.progress(5, "检查安装位置"),
                    2 if (6..=75).contains(&p) => self.progress(p, "复制程序和词库"),
                    4 => failure = p,
                    _ => {}
                }
            }
            if wait == WAIT_TIMEOUT {
                continue;
            }
            ensure!(
                wait == WAIT_OBJECT_0
                    && unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } != 0,
                "无法确认安装结果，请重新运行安装程序"
            );
            break;
        }
        if code != 0 {
            match failure {
                10 => bail!("安装位置不可用，请在本机磁盘上选择一个新文件夹"),
                11 => bail!("请先退出 Zeta 控制中心和正在运行的输入服务，再重试"),
                _ => bail!("无法完成安装（错误 {code}），请检查磁盘空间并关闭正在使用 Zeta 的应用"),
            }
        }
        self.progress(77, "检查输入法注册");
        Ok(true)
    }
}
