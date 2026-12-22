#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ipc;

#[cfg(not(target_os = "linux"))]
use tauri::menu::{Menu, MenuItem};
#[cfg(not(target_os = "linux"))]
use tauri::tray::TrayIconBuilder;
#[cfg(not(target_os = "linux"))]
use tauri::Manager;
#[cfg(not(target_os = "linux"))]
use zeta_core::{InputMode, SemanticApplyMode};
use zeta_core::{DownloadMirror, ThemeConfig};
use zeta_protocol::{
    AssetStatusDto, ConfigSummary, DaemonRequest, DaemonResponse, DoctorReport, LlmProfileUpsert,
    LocalBackendMode, MemoryEntryDto, ModelsOverviewDto, PersonalCommand, PersonalReply,
    ProfileProbeResult, RuntimeBackend, RuntimeConfigPatch,
};

#[tauri::command]
fn get_status() -> Result<DaemonResponse, String> {
    ipc::call_daemon(&DaemonRequest::Status)
}

#[tauri::command]
fn get_stats() -> Result<zeta_core::StatsSnapshot, String> {
    match ipc::call_daemon(&DaemonRequest::GetStats)? {
        DaemonResponse::Stats { stats } => Ok(stats),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn reset_stats() -> Result<(), String> {
    ipc::call_daemon(&DaemonRequest::ResetStats)?;
    Ok(())
}

#[tauri::command]
fn get_doctor() -> Result<DoctorReport, String> {
    match ipc::call_daemon(&DaemonRequest::Doctor)? {
        DaemonResponse::Doctor { report } => Ok(report),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn reload_config() -> Result<DaemonResponse, String> {
    ipc::call_daemon(&DaemonRequest::ReloadConfig)
}

#[tauri::command]
fn get_config() -> Result<ConfigSummary, String> {
    match ipc::call_daemon(&DaemonRequest::GetConfig)? {
        DaemonResponse::Config { config } => Ok(config),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn update_runtime_config(
    patch: RuntimeConfigPatch,
    persist: bool,
) -> Result<ConfigSummary, String> {
    match ipc::call_daemon(&DaemonRequest::UpdateRuntimeConfig { patch, persist })? {
        DaemonResponse::Config { config } => Ok(config),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn get_models() -> Result<ModelsOverviewDto, String> {
    match ipc::call_daemon(&DaemonRequest::GetModels)? {
        DaemonResponse::Models { overview } => Ok(overview),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn download_model(model_id: String, mirror: Option<DownloadMirror>) -> Result<String, String> {
    match ipc::call_daemon(&DaemonRequest::DownloadModel { model_id, mirror })? {
        DaemonResponse::DownloadStarted { url, .. } => Ok(url),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn select_local_backend(
    mode: LocalBackendMode,
    model_id: Option<String>,
    ollama_profile: Option<String>,
    persist: bool,
) -> Result<ModelsOverviewDto, String> {
    match ipc::call_daemon(&DaemonRequest::SelectLocalBackend {
        mode,
        model_id,
        ollama_profile,
        persist,
    })? {
        DaemonResponse::Models { overview } => Ok(overview),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn upsert_llm_profile(
    profile: LlmProfileUpsert,
    persist: bool,
) -> Result<ModelsOverviewDto, String> {
    match ipc::call_daemon(&DaemonRequest::UpsertLlmProfile { profile, persist })? {
        DaemonResponse::Models { overview } => Ok(overview),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn delete_llm_profile(name: String, persist: bool) -> Result<ModelsOverviewDto, String> {
    match ipc::call_daemon(&DaemonRequest::DeleteLlmProfile { name, persist })? {
        DaemonResponse::Models { overview } => Ok(overview),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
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
async fn list_voice_inputs() -> Result<Option<zeta_core::voice::InputDevices>, String> {
    if !cfg!(target_os = "linux") {
        return Ok(None);
    }
    tauri::async_runtime::spawn_blocking(|| {
        match ipc::call_daemon(&DaemonRequest::ListVoiceInputs)? {
            DaemonResponse::VoiceInputs { inputs } => Ok(Some(inputs)),
            DaemonResponse::Error { message } => Err(message),
            _ => Err("输入设备响应无效".into()),
        }
    })
    .await
    .map_err(|_| "无法获取输入设备，请重试".to_owned())?
}

#[tauri::command]
async fn probe_voice(
    config: zeta_core::voice::VoiceConfig,
    key: Option<zeta_protocol::VoiceKeyEdit>,
) -> Result<ProfileProbeResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        match ipc::call_daemon(&DaemonRequest::ProbeVoice { config, key })? {
            DaemonResponse::ProfileProbe { result } => Ok(result),
            DaemonResponse::Error { message } => Err(message),
            _ => Err("语音服务响应无效".into()),
        }
    })
    .await
    .map_err(|_| "连接测试失败".to_owned())?
}

#[tauri::command]
fn probe_llm_profile(name: String) -> Result<ProfileProbeResult, String> {
    match ipc::call_daemon(&DaemonRequest::ProbeLlmProfile { name })? {
        DaemonResponse::ProfileProbe { result } => Ok(result),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn get_theme() -> Result<ThemeConfig, String> {
    match ipc::call_daemon(&DaemonRequest::GetTheme) {
        Ok(DaemonResponse::Theme { theme, .. }) => Ok(theme),
        _ => ThemeConfig::load_or_default(None).map_err(|e| e.to_string()),
    }
}

#[tauri::command]
fn update_theme(theme: ThemeConfig, persist: bool) -> Result<ThemeConfig, String> {
    match ipc::call_daemon(&DaemonRequest::UpdateTheme { theme, persist })? {
        DaemonResponse::Theme { theme, .. } => Ok(theme),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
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
        match ipc::call_daemon(&DaemonRequest::Personal { command }) {
            Ok(DaemonResponse::Personal(reply)) => Ok(reply),
            _ => Err("无法连接个人词库，请检查服务版本和连接".to_owned()),
        }
    })
    .await
    .map_err(|_| "个人词库请求失败".to_owned())?
}

#[tauri::command]
fn list_memory(limit: usize) -> Result<Vec<MemoryEntryDto>, String> {
    match ipc::call_daemon(&DaemonRequest::ListMemory { limit })? {
        DaemonResponse::MemoryList { entries } => Ok(entries),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn forget_memory(raw: String) -> Result<usize, String> {
    match ipc::call_daemon(&DaemonRequest::ForgetMemory { raw })? {
        DaemonResponse::MemoryModified { deleted } => Ok(deleted),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn clear_memory() -> Result<usize, String> {
    match ipc::call_daemon(&DaemonRequest::ClearMemory)? {
        DaemonResponse::MemoryModified { deleted } => Ok(deleted),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn get_user_words() -> Result<(String, String), String> {
    match ipc::call_daemon(&DaemonRequest::GetUserWords)? {
        DaemonResponse::UserWords { path, content } => Ok((path, content)),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn save_user_words(content: String) -> Result<(String, String), String> {
    match ipc::call_daemon(&DaemonRequest::SaveUserWords { content })? {
        DaemonResponse::UserWords { path, content } => Ok((path, content)),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn get_assets() -> Result<AssetStatusDto, String> {
    match ipc::call_daemon(&DaemonRequest::GetAssets)? {
        DaemonResponse::Assets { status } => Ok(status),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn install_rime_dict(
    include_wanxiang: bool,
    mirror: Option<DownloadMirror>,
) -> Result<String, String> {
    match ipc::call_daemon(&DaemonRequest::InstallRimeDict {
        include_wanxiang,
        mirror,
    })? {
        DaemonResponse::AssetTaskStarted { detail, .. } => Ok(detail),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

#[tauri::command]
fn install_llama_runtime(backend: Option<RuntimeBackend>) -> Result<String, String> {
    match ipc::call_daemon(&DaemonRequest::InstallLlamaRuntime { backend })? {
        DaemonResponse::AssetTaskStarted { detail, .. } => Ok(detail),
        DaemonResponse::Error { message } => Err(message),
        other => Err(format!("unexpected response: {other:?}")),
    }
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            // On Linux Wayland, `zeta-wayland` owns the persistent Waybar StatusNotifierItem tray icon
            // so launching the on-demand Control Center does not create a duplicate tray entry.
            #[cfg(not(target_os = "linux"))]
            {
                let show_i =
                    MenuItem::with_id(app, "show", "打开 Zeta 控制中心", true, None::<&str>)?;
                let stream_i =
                    MenuItem::with_id(app, "mode_stream", "切换为流式替换模式", true, None::<&str>)?;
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

                let mut tray = TrayIconBuilder::new()
                    .menu(&menu)
                    .tooltip("Zeta LLM 智能中英文输入法");
                if let Some(icon) = app.default_window_icon() {
                    tray = tray.icon(icon.clone());
                }
                let _ = tray
                    .on_menu_event(|app, event| match event.id.as_ref() {
                        "show" => {
                            if let Some(win) = app.get_webview_window("main") {
                                let _ = win.show();
                                let _ = win.set_focus();
                            }
                        }
                        "mode_stream" => {
                            let _ = ipc::call_daemon(&DaemonRequest::UpdateRuntimeConfig {
                                patch: RuntimeConfigPatch {
                                    input_mode: Some(InputMode::StreamReplace),
                                    ..Default::default()
                                },
                                persist: true,
                            });
                        }
                        "mode_popup" => {
                            let _ = ipc::call_daemon(&DaemonRequest::UpdateRuntimeConfig {
                                patch: RuntimeConfigPatch {
                                    input_mode: Some(InputMode::PreeditPopup),
                                    ..Default::default()
                                },
                                persist: true,
                            });
                        }
                        "sem_suggest" => {
                            let _ = ipc::call_daemon(&DaemonRequest::UpdateRuntimeConfig {
                                patch: RuntimeConfigPatch {
                                    semantic_enabled: Some(true),
                                    semantic_apply_mode: Some(SemanticApplyMode::Suggest),
                                    ..Default::default()
                                },
                                persist: true,
                            });
                        }
                        "reload" => {
                            let _ = ipc::call_daemon(&DaemonRequest::ReloadConfig);
                        }
                        "quit" => {
                            app.exit(0);
                        }
                        _ => {}
                    })
                    .build(app);
            }
            let _ = app;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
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
