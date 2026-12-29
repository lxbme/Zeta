#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod themes;

#[cfg(not(target_os = "linux"))]
use tauri::Manager;
#[cfg(not(target_os = "linux"))]
use tauri::menu::{Menu, MenuItem};
#[cfg(not(target_os = "linux"))]
use tauri::tray::TrayIconBuilder;
use zeta_client::control::{
    AssetStatusDto, ConfigSummary, ControlClient, DoctorReport, LlmProfileUpsert, LocalBackendMode,
    MemoryEntryDto, ModelsOverviewDto, PersonalCommand, PersonalReply, ProfileProbeResult,
    Reloaded, RuntimeBackend, RuntimeConfigPatch, Status, VoiceKeyEdit,
};
#[cfg(not(target_os = "linux"))]
use zeta_client::tray::TrayAction;
use zeta_types::{DownloadMirror, ThemeConfig};
#[cfg(not(target_os = "linux"))]
use zeta_types::{InputMode, SemanticApplyMode};

fn control() -> Result<ControlClient, String> {
    zeta_client::load_socket_path(None)
        .map(ControlClient::new)
        .map_err(|e| format!("config error: {e}"))
}

// Only the webview can read the saved appearance. Match the native surface
// before showing it, without waiting for React or any daemon requests.
#[tauri::command]
fn show_panel(window: tauri::WebviewWindow, dark: bool) -> tauri::Result<()> {
    if !dark {
        let _ = window.set_background_color(Some((255, 255, 255).into()));
    }
    window.show()
}

// Startup reads use blocking IPC. A slow daemon or a network probe in the
// health check must never keep the window thread from painting or closing.
async fn read_control<T: Send + 'static>(
    read: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(read)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_status() -> Result<Status, String> {
    read_control(|| control()?.get_status()).await
}

#[tauri::command]
async fn get_stats() -> Result<zeta_types::StatsSnapshot, String> {
    read_control(|| control()?.get_stats()).await
}

#[tauri::command]
fn reset_stats() -> Result<(), String> {
    control()?.reset_stats()
}

#[tauri::command]
async fn get_doctor() -> Result<DoctorReport, String> {
    read_control(|| control()?.get_doctor()).await
}

#[tauri::command]
fn reload_config() -> Result<Reloaded, String> {
    control()?.reload_config()
}

#[tauri::command]
async fn get_config() -> Result<ConfigSummary, String> {
    read_control(|| control()?.get_config()).await
}

#[tauri::command]
fn update_runtime_config(
    patch: RuntimeConfigPatch,
    persist: bool,
) -> Result<ConfigSummary, String> {
    control()?.update_runtime_config(patch, persist)
}

#[tauri::command]
async fn get_models() -> Result<ModelsOverviewDto, String> {
    read_control(|| control()?.get_models()).await
}

#[tauri::command]
fn download_model(model_id: String, mirror: Option<DownloadMirror>) -> Result<String, String> {
    control()?.download_model(model_id, mirror)
}

#[tauri::command]
fn select_local_backend(
    mode: LocalBackendMode,
    model_id: Option<String>,
    ollama_profile: Option<String>,
    persist: bool,
) -> Result<ModelsOverviewDto, String> {
    control()?.select_local_backend(mode, model_id, ollama_profile, persist)
}

#[tauri::command]
fn upsert_llm_profile(
    profile: LlmProfileUpsert,
    persist: bool,
) -> Result<ModelsOverviewDto, String> {
    control()?.upsert_llm_profile(profile, persist)
}

#[tauri::command]
fn delete_llm_profile(name: String, persist: bool) -> Result<ModelsOverviewDto, String> {
    control()?.delete_llm_profile(name, persist)
}

#[tauri::command]
fn open_voice_key_page(page: String) -> Result<(), String> {
    // Only a provider/region identifier crosses IPC. Never open arbitrary user input.
    let pages: std::collections::HashMap<String, String> =
        serde_json::from_str(include_str!("../../src/voice-key-pages.json"))
            .map_err(|_| "密钥页面配置无效")?;
    let url = pages.get(&page).ok_or("未知的密钥页面")?;
    open::that_detached(url).map_err(|_| "无法打开系统浏览器".into())
}

#[tauri::command]
async fn list_voice_inputs() -> Result<Option<zeta_types::voice::InputDevices>, String> {
    if !cfg!(any(target_os = "linux", target_os = "windows")) {
        return Ok(None);
    }
    tauri::async_runtime::spawn_blocking(|| control()?.list_voice_inputs().map(Some))
        .await
        .map_err(|_| "无法获取输入设备，请重试".to_owned())?
}

#[tauri::command]
async fn probe_voice(
    config: zeta_types::voice::VoiceConfig,
    key: Option<VoiceKeyEdit>,
) -> Result<ProfileProbeResult, String> {
    tauri::async_runtime::spawn_blocking(move || control()?.probe_voice(config, key))
        .await
        .map_err(|_| "连接测试失败".to_owned())?
}

#[tauri::command]
fn probe_llm_profile(name: String) -> Result<ProfileProbeResult, String> {
    control()?.probe_llm_profile(name)
}

#[tauri::command]
async fn get_theme() -> Result<ThemeConfig, String> {
    read_control(|| {
        control()
            .and_then(|client| client.get_theme())
            .or_else(|_| ThemeConfig::load_or_default(None).map_err(|e| e.to_string()))
    })
    .await
}

#[tauri::command]
fn update_theme(theme: ThemeConfig, persist: bool) -> Result<ThemeConfig, String> {
    control()?.update_theme(theme, persist)
}

#[tauri::command]
fn apply_theme_preset(preset: String) -> Result<ThemeConfig, String> {
    let theme = ThemeConfig::preset(&preset);
    update_theme(theme, true)
}

#[tauri::command]
async fn personal(command: PersonalCommand) -> Result<PersonalReply, String> {
    // Management can wait for a durable receipt. Keep the webview responsive
    // and never echo a key, response payload or IPC error into diagnostics.
    tauri::async_runtime::spawn_blocking(move || {
        control()
            .and_then(|client| client.personal(command))
            .map_err(|_| "无法连接个人词库，请检查服务版本和连接".to_owned())
    })
    .await
    .map_err(|_| "个人词库请求失败".to_owned())?
}

#[tauri::command]
async fn list_memory(limit: usize) -> Result<Vec<MemoryEntryDto>, String> {
    read_control(move || control()?.list_memory(limit)).await
}

#[tauri::command]
fn forget_memory(raw: String) -> Result<usize, String> {
    control()?.forget_memory(raw)
}

#[tauri::command]
fn clear_memory() -> Result<usize, String> {
    control()?.clear_memory()
}

#[tauri::command]
async fn get_user_words() -> Result<(String, String), String> {
    read_control(|| control()?.get_user_words()).await
}

#[tauri::command]
fn save_user_words(content: String) -> Result<(String, String), String> {
    control()?.save_user_words(content)
}

#[tauri::command]
async fn get_assets() -> Result<AssetStatusDto, String> {
    read_control(|| control()?.get_assets()).await
}

#[tauri::command]
fn install_rime_dict(
    include_wanxiang: bool,
    mirror: Option<DownloadMirror>,
) -> Result<String, String> {
    control()?.install_rime_dict(include_wanxiang, mirror)
}

#[tauri::command]
fn install_llama_runtime(backend: Option<RuntimeBackend>) -> Result<String, String> {
    control()?.install_llama_runtime(backend)
}

#[cfg(not(target_os = "linux"))]
fn tray_icon() -> tauri::image::Image<'static> {
    // Windows can use a dark taskbar independently of the app's theme.
    #[cfg(windows)]
    {
        use winreg::{RegKey, enums::HKEY_CURRENT_USER};
        let light = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|key| key.get_value::<u32, _>("SystemUsesLightTheme"));
        if matches!(light, Ok(0)) {
            return tauri::include_image!("../../../brand/launcher/tray/dark-32.png");
        }
    }
    tauri::include_image!("../../../brand/launcher/tray/light-32.png")
}

fn main() {
    let mut builder = tauri::Builder::default();
    if std::env::args_os().skip(1).any(|arg| arg == "--onboarding") {
        builder = builder.append_invoke_initialization_script("window.__ZETA_ONBOARDING__ = true;");
    }
    builder
        .on_page_load(|webview, payload| {
            // Leave a visible, closable window if the entry script fails to load.
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                let _ = webview.window().show();
            }
        })
        .setup(|app| {
            // On Linux Wayland, `zeta-wayland` owns the persistent Waybar StatusNotifierItem tray icon
            // so launching the on-demand Control Center does not create a duplicate tray entry.
            #[cfg(not(target_os = "linux"))]
            {
                let show_i =
                    MenuItem::with_id(app, "show", "打开 Zeta 控制中心", true, None::<&str>)?;
                let stream_i = MenuItem::with_id(
                    app,
                    "mode_stream",
                    "切换为流式替换模式",
                    true,
                    None::<&str>,
                )?;
                let popup_i =
                    MenuItem::with_id(app, "mode_popup", "切换为传统弹窗模式", true, None::<&str>)?;
                let sem_i = MenuItem::with_id(
                    app,
                    "sem_suggest",
                    "开启语义校验（轻提示）",
                    true,
                    None::<&str>,
                )?;
                let reload_i =
                    MenuItem::with_id(app, "reload", "热重载配置与词库", true, None::<&str>)?;
                let quit_i = MenuItem::with_id(app, "quit", "退出控制中心", true, None::<&str>)?;

                let menu = Menu::with_items(
                    app,
                    &[&show_i, &stream_i, &popup_i, &sem_i, &reload_i, &quit_i],
                )?;

                let _ = TrayIconBuilder::with_id("zeta")
                    .menu(&menu)
                    .icon_templated(tray_icon())
                    .tooltip("Zeta LLM 智能中英文输入法")
                    .on_menu_event(|app, event| match event.id.as_ref() {
                        "show" => {
                            if let Some(win) = app.get_webview_window("main") {
                                let _ = win.show();
                                let _ = win.set_focus();
                            }
                        }
                        "quit" => app.exit(0),
                        id => {
                            let action = match id {
                                "mode_stream" => TrayAction::InputMode(InputMode::StreamReplace),
                                "mode_popup" => TrayAction::InputMode(InputMode::PreeditPopup),
                                "sem_suggest" => {
                                    TrayAction::Semantic(Some(SemanticApplyMode::Suggest))
                                }
                                "reload" => TrayAction::Reload,
                                _ => return,
                            };
                            let _ = control().and_then(|client| client.apply_tray(action));
                        }
                    })
                    .build(app);
                #[cfg(windows)]
                if let Some(window) = app.get_webview_window("main") {
                    let handle = app.handle().clone();
                    window.on_window_event(move |event| {
                        if matches!(event, tauri::WindowEvent::ThemeChanged(_))
                            && let Some(tray) = handle.tray_by_id("zeta")
                        {
                            let _ = tray.set_icon(Some(tray_icon()));
                        }
                    });
                }
            }
            let _ = app;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            show_panel,
            get_status,
            get_stats,
            reset_stats,
            get_doctor,
            reload_config,
            get_config,
            update_runtime_config,
            get_models,
            download_model,
            select_local_backend,
            upsert_llm_profile,
            delete_llm_profile,
            probe_llm_profile,
            list_voice_inputs,
            probe_voice,
            open_voice_key_page,
            get_theme,
            themes::theme_catalog,
            themes::theme_open,
            themes::theme_save,
            themes::theme_apply,
            themes::theme_delete,
            themes::theme_import,
            themes::theme_export,
            themes::theme_preview,
            themes::theme_thumbnail,
            themes::theme_image,
            update_theme,
            apply_theme_preset,
            personal,
            list_memory,
            forget_memory,
            clear_memory,
            get_user_words,
            save_user_words,
            get_assets,
            install_rime_dict,
            install_llama_runtime,
        ])
        .run(tauri::generate_context!())
        .expect("error running Zeta Control Center");
}
