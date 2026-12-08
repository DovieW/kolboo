use tauri::{
    menu::{Menu, MenuItem, Submenu},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Listener, Manager,
};

use crate::commands;
use crate::events;
use crate::history::HistoryStorage;
use crate::llm;
use crate::pipeline;
use crate::pipeline::normalize_stt_language_setting;
use crate::request_log::{RequestLogStore, RequestLogsRetentionConfig};
use crate::settings::store::SettingsReadMode;
use crate::settings::{self, default_values};
use crate::settings_view;
use crate::state::TrayKeepAlive;
use crate::stt;
use crate::{get_setting_from_store, stats};

const TRAY_HISTORY_LIMIT: usize = 10;
const TRAY_HISTORY_SCAN_LIMIT: usize = 50;
const TRAY_HISTORY_MENU_ID: &str = "tray-history";
const TRAY_HISTORY_EMPTY_ID: &str = "tray-history-empty";
const TRAY_HISTORY_ITEM_ID_PREFIX: &str = "tray-history-copy::";

pub(crate) mod main_window;
pub(crate) mod startup;
mod tray_controls;

fn schedule_single_instance_emit(app: AppHandle, event: &str, delays_ms: &[u64]) {
    let event = event.to_string();
    for delay_ms in delays_ms {
        let app_emit = app.clone();
        let event = event.clone();
        let delay_ms = *delay_ms;
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            let _ = app_emit.emit(event.as_str(), ());
        });
    }
}

pub(crate) fn show_main_window(app: &AppHandle, source: &str, notify_event: Option<&str>) {
    show_main_window_with_spawner(app, source, notify_event, spawn_main_window_worker);
}

type MainWindowTask = Box<dyn FnOnce() + Send + 'static>;
type MainWindowSpawner = fn(MainWindowTask) -> std::io::Result<std::thread::JoinHandle<()>>;

fn spawn_main_window_worker(task: MainWindowTask) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("kolboo-main-window".into())
        .spawn(task)
}

fn show_main_window_with_spawner(
    app: &AppHandle,
    source: &str,
    notify_event: Option<&str>,
    spawn: MainWindowSpawner,
) {
    // Claim before inspecting the registry: a builder registers its window
    // before geometry/close configuration has finished.
    if app
        .state::<crate::state::AppState>()
        .main_window_creating
        .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        if let Some(event) = notify_event {
            schedule_single_instance_emit(app.clone(), event, &[300, 800, 1400]);
        }
        return;
    }
    let Some(window) = app.get_webview_window("main") else {
        // Recreate main window if it was previously closed/destroyed.
        // NOTE: Creating windows from synchronous event handlers can deadlock on Windows,
        // so we do it on a separate thread.
        let app_handle = app.clone();
        let source = source.to_string();
        let notify_event = notify_event.map(|event| event.to_string());
        if spawn(Box::new(move || {
            log::info!("{source}: creating main window");
            if let Ok(w) = main_window::create(&app_handle) {
                let shown = main_window_operations_succeeded(
                    &w,
                    &[w.unminimize(), w.show(), w.set_focus()],
                );
                report_main_window_result(&app_handle, shown);
                if let Some(event) = notify_event.as_deref() {
                    schedule_single_instance_emit(app_handle.clone(), event, &[300, 800, 1400]);
                }
                log::debug!(
                    "{source}: main window created (presentation_requests_accepted={shown})"
                );
            }
            app_handle
                .state::<crate::state::AppState>()
                .main_window_creating
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }))
        .is_err()
        {
            // Resource exhaustion must not panic or permanently strand the
            // single-flight gate. No OS error payload or user content is logged.
            app.state::<crate::state::AppState>()
                .main_window_creating
                .store(false, std::sync::atomic::Ordering::SeqCst);
            report_main_window_result(app, false);
        }
        return;
    };

    let visible_before = window.is_visible().ok();
    log::info!("{source}: attempting to show main window (visible_before={visible_before:?})");

    // If the window was previously on a disconnected monitor, showing/focusing may succeed
    // but the window can still be effectively invisible. Centering is a good recovery.
    // A brief always-on-top toggle can help bring the window above other windows on Windows.
    let shown = main_window_operations_succeeded(
        &window,
        &[
            window.unminimize(),
            window.show(),
            window.center(),
            window.set_always_on_top(true),
            window.set_focus(),
            window.set_always_on_top(false),
        ],
    );
    report_main_window_result(app, shown);

    if let Some(event) = notify_event {
        schedule_single_instance_emit(app.clone(), event, &[150]);
    }

    let visible_after = window.is_visible().ok();
    log::info!("{source}: done (visible_after={visible_after:?})");
    app.state::<crate::state::AppState>()
        .main_window_creating
        .store(false, std::sync::atomic::Ordering::SeqCst);
}

fn main_window_operations_succeeded(
    window: &tauri::WebviewWindow,
    operations: &[tauri::Result<()>],
) -> bool {
    // Setters acknowledge queued work, even for a recently destroyed handle.
    // Verify the native control channel is still live. Mapping is asynchronous,
    // so a valid currently-hidden page is not itself a presentation failure.
    operations.iter().all(Result::is_ok) && window.is_visible().is_ok()
}

fn report_main_window_result(app: &AppHandle, succeeded: bool) -> bool {
    let state = app.state::<crate::state::AppState>();
    let reported = &state.main_window_failure_reported;
    if succeeded {
        reported.store(false, std::sync::atomic::Ordering::SeqCst);
        return false;
    }
    if reported.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    crate::runtime_diagnostics::record(crate::runtime_diagnostics::Event::Failure(
        crate::runtime_diagnostics::Failure::MainWindow,
    ));
    log::warn!("Main window unavailable; reopening can retry");
    true
}

fn history_menu_preview(text: &str, max_chars: usize) -> Option<String> {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return None;
    }

    let mut chars = normalized.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        Some(format!("{prefix}..."))
    } else {
        Some(prefix)
    }
}

fn build_history_submenu(app: &AppHandle) -> tauri::Result<Submenu<tauri::Wry>> {
    let submenu = Submenu::with_id(app, TRAY_HISTORY_MENU_ID, "History", true)?;

    let entries = if let Some(history) = app.try_state::<HistoryStorage>() {
        match history.get_all(Some(TRAY_HISTORY_SCAN_LIMIT)) {
            Ok(items) => items,
            Err(e) => {
                log::warn!("Tray menu: failed to load history for submenu: {}", e);
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };

    let mut added = 0usize;
    for entry in entries {
        if added >= TRAY_HISTORY_LIMIT {
            break;
        }

        let Some(preview) = history_menu_preview(&entry.text, 70) else {
            continue;
        };

        let item_id = format!("{TRAY_HISTORY_ITEM_ID_PREFIX}{}", entry.id);
        let label = format!("{}. {}", added + 1, preview);
        let item = MenuItem::with_id(app, item_id, label, true, None::<&str>)?;
        submenu.append(&item)?;
        added += 1;
    }

    if added == 0 {
        let empty_item = MenuItem::with_id(
            app,
            TRAY_HISTORY_EMPTY_ID,
            "No history yet",
            false,
            None::<&str>,
        )?;
        submenu.append(&empty_item)?;
    }

    Ok(submenu)
}

fn build_tray_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let show_item = MenuItem::with_id(app, "show", "Show Window", true, None::<&str>)?;
    let microphones = tray_controls::build(app, &crate::audio_capture::list_input_devices_v2())?;
    let [profile, preset] = tray_controls::context_items(app)?;
    let history_submenu = build_history_submenu(app)?;
    let diagnostics_item = MenuItem::with_id(
        app,
        "export_diagnostics",
        "Export Diagnostics",
        true,
        None::<&str>,
    )?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    Menu::with_items(
        app,
        &[
            &show_item,
            &microphones,
            &profile,
            &preset,
            &history_submenu,
            &diagnostics_item,
            &quit_item,
        ],
    )
}

/// Setup system tray
pub(crate) fn setup_tray(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let menu = build_tray_menu(app)?;

    // Use the same tray icon everywhere (full-color, brand-consistent).
    // NOTE: Some platforms (notably macOS) have UI conventions around template icons,
    // but we intentionally keep it consistent with the rest of the app branding.
    let icon_bytes = include_bytes!("../../icons/32x32.png");
    let icon = tauri::image::Image::from_bytes(icon_bytes)?;

    let tray = TrayIconBuilder::new()
        .icon(icon)
        .icon_as_template(false)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => {
                log::info!("Tray menu: show");
                show_main_window(app, "tray-menu-show", None);
            }
            "export_diagnostics" => {
                log::info!("Tray menu: export diagnostics");
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    match crate::commands::diagnostics::export_diagnostics_zip(&app) {
                        Ok(path) => {
                            log::info!("Diagnostics exported to {}", path.display());
                            // Open the containing folder so the user can find it
                            if let Some(parent) = path.parent() {
                                let _ = open::that(parent);
                            }
                        }
                        Err(e) => {
                            log::error!("Failed to export diagnostics: {e}");
                        }
                    }
                });
            }
            "quit" => {
                log::info!("Tray menu: quit");
                // Emit disconnect request to frontend before exiting
                if let Some(window) = app.get_webview_window("overlay") {
                    let _ = window.emit(events::EVENT_REQUEST_DISCONNECT, ());
                }
                // Give frontend time to disconnect gracefully
                std::thread::sleep(std::time::Duration::from_millis(500));
                app.exit(0);
            }
            id if id.starts_with(TRAY_HISTORY_ITEM_ID_PREFIX) => {
                let entry_id = &id[TRAY_HISTORY_ITEM_ID_PREFIX.len()..];
                let Some(history) = app.try_state::<HistoryStorage>() else {
                    log::warn!("Tray menu: history storage missing");
                    return;
                };

                match history.get_by_id(entry_id) {
                    Ok(Some(entry)) => {
                        if entry.text.trim().is_empty() {
                            log::info!("Tray menu: selected history item is empty ({entry_id})");
                            return;
                        }

                        if let Err(e) =
                            crate::text::inject::copy_to_clipboard_and_notify(app, &entry.text)
                        {
                            log::warn!(
                                "Tray menu: failed to copy history item {} to clipboard: {}",
                                entry_id,
                                e
                            );
                        } else {
                            log::info!("Tray menu: copied history item {} to clipboard", entry_id);
                        }
                    }
                    Ok(None) => {
                        log::warn!("Tray menu: history item not found: {}", entry_id);
                    }
                    Err(e) => {
                        log::warn!(
                            "Tray menu: failed to fetch history item {}: {}",
                            entry_id,
                            e
                        );
                    }
                }
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            match event {
                // On Windows, a double click triggers two `Click` events plus one `DoubleClick`.
                // If we "toggle" visibility on click, the two clicks cancel each other out and it
                // looks like double click does nothing.
                TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
                | TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } => {
                    log::info!("Tray icon: activate (left click/double-click)");
                    let app = tray.app_handle();
                    show_main_window(app, "tray-icon-activate", None);
                }
                _ => {}
            }
        })
        .build(app)?;

    // Keep the tray handle alive for the lifetime of the app.
    // This helps ensure click + menu callbacks keep firing reliably.
    #[cfg(desktop)]
    {
        let keepalive = app.state::<TrayKeepAlive>();
        keepalive.set(tray);
    }

    app.on_menu_event(tray_controls::on_menu_event);

    for event in [
        events::EVENT_SETTINGS_CHANGED,
        events::EVENT_PIPELINE_STATE_CHANGED,
        events::EVENT_HISTORY_CHANGED,
    ] {
        let handle = app.clone();
        app.listen(event, move |_| refresh_tray_menu(&handle, build_tray_menu));
    }

    Ok(())
}

fn refresh_tray_menu(
    app: &AppHandle,
    build_menu: fn(&AppHandle) -> tauri::Result<Menu<tauri::Wry>>,
) {
    if !app.state::<TrayKeepAlive>().refresh.request() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        loop {
            app.state::<TrayKeepAlive>().refresh.begin();
            if let Ok(menu) = build_menu(&app) {
                // Release the state mutex before native menu dispatch (Windows GUI thread).
                let tray = app
                    .state::<TrayKeepAlive>()
                    .tray
                    .lock()
                    .ok()
                    .and_then(|slot| slot.clone());
                if let Some(tray) = tray {
                    let _ = tray.set_menu(Some(menu));
                }
            }
            if !app.state::<TrayKeepAlive>().refresh.finish() {
                break;
            }
        }
    });
}

/// Initialize the recording pipeline from settings in the store
#[cfg(desktop)]
pub(crate) fn initialize_pipeline_from_settings(app: &AppHandle) -> pipeline::SharedPipeline {
    use std::collections::HashMap;
    use std::time::Duration;

    // Read STT settings from store
    let stt_provider: String = get_setting_from_store(app, "stt_provider", "groq".to_string());

    // Read STT model from store
    let stt_model: Option<String> = get_setting_from_store(app, "stt_model", None);

    // Read STT language from store ("auto" => None)
    let stt_language_raw: Option<String> = get_setting_from_store(app, "stt_language", None);
    let stt_language = normalize_stt_language_setting(stt_language_raw);

    // Read global STT transcription prompt from store
    let stt_transcription_prompt: Option<String> =
        get_setting_from_store(app, "stt_transcription_prompt", None);

    // Read STT timeout from store (seconds)
    let stt_timeout_seconds_raw: f64 = get_setting_from_store(app, "stt_timeout_seconds", 10.0);
    let stt_timeout_seconds: f64 =
        if stt_timeout_seconds_raw.is_finite() && stt_timeout_seconds_raw > 0.0 {
            stt_timeout_seconds_raw
        } else {
            log::warn!(
                "Invalid stt_timeout_seconds value in store ({}); falling back to 10s",
                stt_timeout_seconds_raw
            );
            10.0
        };

    // Read all available STT API keys (for per-profile provider overrides at runtime)
    let mut stt_api_keys: HashMap<String, String> = HashMap::new();
    for provider in [
        "openai",
        "fireworks",
        "aquavoice",
        "groq",
        "elevenlabs",
        "assemblyai",
        "speechmatics",
        "deepgram",
    ] {
        let key_name = format!("{}_api_key", provider);
        let key: String = crate::secrets::get_api_key(app, &key_name).unwrap_or_default();
        if !key.is_empty() {
            stt_api_keys.insert(provider.to_string(), key);
        }
    }

    // Get the appropriate API key based on provider
    let stt_api_key: String = match stt_provider.as_str() {
        "openai" => crate::secrets::get_api_key(app, "openai_api_key").unwrap_or_default(),
        "fireworks" => crate::secrets::get_api_key(app, "fireworks_api_key").unwrap_or_default(),
        "aquavoice" => crate::secrets::get_api_key(app, "aquavoice_api_key").unwrap_or_default(),
        "groq" => crate::secrets::get_api_key(app, "groq_api_key").unwrap_or_default(),
        "elevenlabs" => crate::secrets::get_api_key(app, "elevenlabs_api_key").unwrap_or_default(),
        "assemblyai" => crate::secrets::get_api_key(app, "assemblyai_api_key").unwrap_or_default(),
        "speechmatics" => {
            crate::secrets::get_api_key(app, "speechmatics_api_key").unwrap_or_default()
        }
        "deepgram" => crate::secrets::get_api_key(app, "deepgram_api_key").unwrap_or_default(),
        _ => String::new(),
    };

    // Read VAD settings from store
    let vad_settings: settings::VadSettings =
        get_setting_from_store(app, "vad_settings", settings::VadSettings::default());

    // Read quiet-audio gate settings from store
    let default_pipeline_config = pipeline::PipelineConfig::default();

    let sanitize_quiet_duration_secs = |v: f32, fallback: f32| -> f32 {
        if !v.is_finite() {
            return fallback;
        }
        // UI clamps to a small range; keep this defensive in case the store was edited.
        if v < 0.0 {
            return fallback;
        }
        v.min(30.0)
    };

    let sanitize_quiet_dbfs_threshold = |v: f32, fallback: f32| -> f32 {
        if !v.is_finite() {
            return fallback;
        }
        // dBFS thresholds should be negative. If the store contains 0 or a positive number,
        // the quiet gate would (almost) always trigger.
        if v > -1.0 {
            return fallback;
        }
        v.clamp(-120.0, -1.0)
    };
    let quiet_audio_gate_enabled: bool = get_setting_from_store(
        app,
        "quiet_audio_gate_enabled",
        default_pipeline_config.quiet_audio_gate_enabled,
    );
    let quiet_audio_min_duration_secs: f32 = get_setting_from_store(
        app,
        "quiet_audio_min_duration_secs",
        default_pipeline_config.quiet_audio_min_duration_secs,
    );
    let quiet_audio_rms_dbfs_threshold: f32 = get_setting_from_store(
        app,
        "quiet_audio_rms_dbfs_threshold",
        default_pipeline_config.quiet_audio_rms_dbfs_threshold,
    );
    let quiet_audio_peak_dbfs_threshold: f32 = get_setting_from_store(
        app,
        "quiet_audio_peak_dbfs_threshold",
        default_pipeline_config.quiet_audio_peak_dbfs_threshold,
    );

    let quiet_audio_min_duration_secs = sanitize_quiet_duration_secs(
        quiet_audio_min_duration_secs,
        default_pipeline_config.quiet_audio_min_duration_secs,
    );
    let quiet_audio_rms_dbfs_threshold = sanitize_quiet_dbfs_threshold(
        quiet_audio_rms_dbfs_threshold,
        default_pipeline_config.quiet_audio_rms_dbfs_threshold,
    );
    let quiet_audio_peak_dbfs_threshold = sanitize_quiet_dbfs_threshold(
        quiet_audio_peak_dbfs_threshold,
        default_pipeline_config.quiet_audio_peak_dbfs_threshold,
    );

    // Read experimental noise gate settings from store.
    // New key is `noise_gate_threshold_dbfs` (Option<f32>), with legacy fallback to
    // `noise_gate_strength` (0..=100 mapped to -75..-30 dBFS).
    let sanitize_noise_gate_threshold_dbfs = |v: f32| -> Option<f32> {
        if !v.is_finite() {
            return None;
        }
        Some(v.clamp(-75.0, -30.0))
    };

    let noise_gate_threshold_dbfs: Option<f32> = {
        let raw: Option<f32> = get_setting_from_store(app, "noise_gate_threshold_dbfs", None);
        if let Some(v) = raw.and_then(sanitize_noise_gate_threshold_dbfs) {
            Some(v)
        } else {
            // Legacy fallback
            let strength_raw: u64 = get_setting_from_store(app, "noise_gate_strength", 0u64);
            let strength = (strength_raw.min(100) as u8) as f32;
            if strength <= 0.0 {
                None
            } else {
                let t = strength / 100.0;
                Some((-75.0 + (-30.0 + 75.0) * t).clamp(-75.0, -30.0))
            }
        }
    };

    // Read voice-pickup preprocessing toggles from store.
    let audio_downmix_to_mono: bool = get_setting_from_store(
        app,
        "audio_downmix_to_mono",
        default_pipeline_config.audio_downmix_to_mono,
    );
    let audio_resample_to_16khz: bool = get_setting_from_store(
        app,
        "audio_resample_to_16khz",
        default_pipeline_config.audio_resample_to_16khz,
    );
    let audio_highpass_enabled: bool = get_setting_from_store(
        app,
        "audio_highpass_enabled",
        default_pipeline_config.audio_highpass_enabled,
    );
    let audio_agc_enabled: bool = get_setting_from_store(
        app,
        "audio_agc_enabled",
        default_pipeline_config.audio_agc_enabled,
    );
    let audio_noise_suppression_enabled: bool = get_setting_from_store(
        app,
        "audio_noise_suppression_enabled",
        default_pipeline_config.audio_noise_suppression_enabled,
    );

    let quiet_audio_require_speech: bool = get_setting_from_store(
        app,
        "quiet_audio_require_speech",
        default_pipeline_config.quiet_audio_require_speech,
    );

    // Read LLM settings from store
    let rewrite_llm_enabled: bool = get_setting_from_store(
        app,
        "rewrite_llm_enabled",
        default_values::DEFAULT_REWRITE_LLM_ENABLED,
    );
    let llm_provider_setting: Option<String> = get_setting_from_store(app, "llm_provider", None);
    let llm_model_setting: Option<String> = get_setting_from_store(app, "llm_model", None);

    // Optional provider-specific reasoning/thinking knobs.
    // These are ignored unless the selected provider/model supports them.
    let openai_reasoning_effort: Option<String> =
        get_setting_from_store(app, "openai_reasoning_effort", None);
    let gemini_thinking_budget: Option<i64> =
        get_setting_from_store(app, "gemini_thinking_budget", None);
    let gemini_thinking_level: Option<String> =
        get_setting_from_store(app, "gemini_thinking_level", None);
    let anthropic_thinking_budget: Option<i64> =
        get_setting_from_store(app, "anthropic_thinking_budget", None);

    // If the user never explicitly selected a model, treat "default" as the provider's
    // concrete default model so request logs can display the exact model used.
    let llm_provider_effective = llm_provider_setting
        .clone()
        .unwrap_or_else(|| "openai".to_string());
    let llm_model_effective: Option<String> = llm_model_setting.or_else(|| {
        if rewrite_llm_enabled {
            llm::default_llm_model_for_provider(llm_provider_effective.as_str())
                .map(|m| m.to_string())
        } else {
            None
        }
    });

    let llm_api_key: String = llm_provider_setting
        .as_deref()
        .map(|provider| {
            let key_name = format!("{}_api_key", provider);
            crate::secrets::get_api_key(app, &key_name).unwrap_or_default()
        })
        .unwrap_or_default();

    // IMPORTANT: `enabled` is only the global toggle. The effective provider/key is resolved
    // per transcription based on the active profile.
    let llm_enabled = rewrite_llm_enabled;

    // Read all available LLM API keys (for per-profile provider overrides at runtime)
    let mut llm_api_keys: HashMap<String, String> = HashMap::new();
    for provider in [
        "openai",
        "fireworks",
        "anthropic",
        "groq",
        "gemini",
        "cohere",
        "cerebras",
    ] {
        let key_name = format!("{}_api_key", provider);
        let key: String = crate::secrets::get_api_key(app, &key_name).unwrap_or_default();
        if !key.is_empty() {
            llm_api_keys.insert(provider.to_string(), key);
        }
    }

    for provider in crate::custom_providers::load(app) {
        if let Some(key) = crate::secrets::get_api_key(app, &provider.key_name()) {
            stt_api_keys.insert(provider.id.clone(), key.clone());
            llm_api_keys.insert(provider.id, key);
        }
    }

    // Read rewrite prompt sections + per-program profiles from store
    //
    // `cleanup_prompt_sections` is treated as overrides on top of the built-in defaults.
    // Each program profile can further override individual sections.
    let cleanup_prompt_sections: Option<settings::CleanupPromptSectionsSetting> =
        get_setting_from_store(app, "cleanup_prompt_sections", None);
    let base_prompts: llm::PromptSections = cleanup_prompt_sections
        .as_ref()
        .map(|o| o.apply_to(&llm::PromptSections::default()))
        .unwrap_or_default();

    let loaded_model_settings = crate::model_selection::read_model_settings(app);
    let model_selections = loaded_model_settings.selections;
    let model_selection_error = loaded_model_settings.error;
    let rewrite_program_prompt_profiles = loaded_model_settings.profiles;
    let rewrite_program_prompt_profiles =
        settings::filter_enabled_rewrite_profiles(rewrite_program_prompt_profiles);

    let program_prompt_profiles = crate::llm::profile_conversion::build_program_prompt_profiles(
        rewrite_program_prompt_profiles,
        &base_prompts,
    );

    // Microphone selection (backend / CPAL).
    // Historical key name is `selected_mic_id` (originally from browser deviceId).
    // Newer builds store a backend-generated selection token (unique per enumerated device).
    // Older builds stored a CPAL device *name*.
    // The audio capture layer accepts both.
    let input_device_name: Option<String> = {
        let raw: Option<String> = get_setting_from_store(app, "selected_mic_id", None);
        raw.and_then(|s| {
            let t = s.trim().to_string();
            if t.is_empty() || t == "default" {
                None
            } else {
                Some(t)
            }
        })
    };

    // Microphone capture behavior.
    // - hot_mic_enabled: keep the input stream open while idle and maintain a rolling pre-roll
    // - hot_mic_pre_roll_ms: pre-roll duration (ms) to prepend at record start
    // - mic_auto_recover_enabled: watchdog the stream and attempt restart on hangs/disconnects
    let hot_mic_enabled: bool = get_setting_from_store(
        app,
        "hot_mic_enabled",
        default_values::DEFAULT_HOT_MIC_ENABLED,
    );
    let hot_mic_pre_roll_ms: u32 = get_setting_from_store(
        app,
        "hot_mic_pre_roll_ms",
        default_values::DEFAULT_HOT_MIC_PRE_ROLL_MS,
    )
    .min(5000);
    let mic_auto_recover_enabled: bool = get_setting_from_store(
        app,
        "mic_auto_recover_enabled",
        default_values::DEFAULT_MIC_AUTO_RECOVER_ENABLED,
    );

    let proxy_settings: settings::ProxySettings =
        get_setting_from_store(app, "proxy_settings", settings::ProxySettings::default());

    let whisper_server_base_url: Option<String> = {
        let raw: Option<String> = get_setting_from_store(app, "whisper_server_base_url", None);
        crate::app_shared::normalize_optional_string(raw)
    };

    let ollama_url: Option<String> = {
        let raw: Option<String> = get_setting_from_store(app, "ollama_url", None);
        crate::app_shared::normalize_optional_base_url(raw)
    };
    let ocr_base_url: Option<String> = {
        let raw: Option<String> = get_setting_from_store(app, "ocr_base_url", None);
        crate::app_shared::normalize_optional_base_url(raw)
    };
    let ocr_model: String = get_setting_from_store(
        app,
        "ocr_model",
        default_values::DEFAULT_OCR_MODEL.to_string(),
    );
    let ocr_auth_mode: String = get_setting_from_store(
        app,
        "ocr_auth_mode",
        default_values::DEFAULT_OCR_AUTH_MODE.to_string(),
    );
    let ocr_prompt: String = {
        let raw: String = get_setting_from_store(
            app,
            "ocr_prompt",
            crate::ocr::OCR_PROMPT_DEFAULT.to_string(),
        );
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            crate::ocr::OCR_PROMPT_DEFAULT.to_string()
        } else {
            trimmed
        }
    };
    let ocr_max_tokens: u32 =
        get_setting_from_store(app, "ocr_max_tokens", crate::ocr::OCR_MAX_TOKENS_DEFAULT)
            .clamp(1, 4096);
    let ocr_temperature: f64 =
        get_setting_from_store(app, "ocr_temperature", crate::ocr::OCR_TEMPERATURE_DEFAULT)
            .clamp(0.0, 2.0);
    let ocr_top_p: f64 =
        get_setting_from_store(app, "ocr_top_p", crate::ocr::OCR_TOP_P_DEFAULT).clamp(0.0, 1.0);
    let ocr_request_timeout_ms: u64 = get_setting_from_store(
        app,
        "ocr_request_timeout_ms",
        default_values::DEFAULT_OCR_REQUEST_TIMEOUT_MS,
    );
    let ocr_context_max_chars: u64 = get_setting_from_store(
        app,
        "ocr_context_max_chars",
        default_values::DEFAULT_OCR_CONTEXT_MAX_CHARS,
    );
    let rewrite_active_window_ocr_mode: String = get_setting_from_store(
        app,
        "rewrite_active_window_ocr_mode",
        default_values::DEFAULT_ACTIVE_WINDOW_OCR_MODE.to_string(),
    );
    let quick_replace_active_window_ocr_mode: String = get_setting_from_store(
        app,
        "quick_replace_active_window_ocr_mode",
        default_values::DEFAULT_ACTIVE_WINDOW_OCR_MODE.to_string(),
    );
    let quick_ask_active_window_ocr_mode: String = get_setting_from_store(
        app,
        "quick_ask_active_window_ocr_mode",
        default_values::DEFAULT_ACTIVE_WINDOW_OCR_MODE.to_string(),
    );
    let ocr_auto_capture_timing: String = get_setting_from_store(
        app,
        "ocr_auto_capture_timing",
        default_values::DEFAULT_OCR_AUTO_CAPTURE_TIMING.to_string(),
    );
    let ocr_hallucination_protection: bool = get_setting_from_store(
        app,
        "ocr_hallucination_protection",
        default_values::DEFAULT_OCR_HALLUCINATION_PROTECTION,
    );
    let ocr_hallucination_threshold: u64 = get_setting_from_store(
        app,
        "ocr_hallucination_threshold",
        default_values::DEFAULT_OCR_HALLUCINATION_THRESHOLD,
    );
    let ocr_resize_max_dimension: u32 = get_setting_from_store(
        app,
        "ocr_resize_max_dimension",
        default_values::DEFAULT_OCR_RESIZE_MAX_DIMENSION,
    );
    let ocr_resize_filter: String = get_setting_from_store(
        app,
        "ocr_resize_filter",
        default_values::DEFAULT_OCR_RESIZE_FILTER.to_string(),
    );

    #[cfg(feature = "local-whisper")]
    let whisper_model_path: Option<std::path::PathBuf> = {
        use crate::stt::WhisperModel;

        let model_id: String = get_setting_from_store(
            app,
            "local_whisper_model_id",
            default_values::DEFAULT_LOCAL_WHISPER_MODEL_ID.to_string(),
        );
        let model = match model_id.trim().to_lowercase().as_str() {
            "tiny" => WhisperModel::Tiny,
            "tinyen" | "tiny_en" | "tiny-en" => WhisperModel::TinyEn,
            "base" => WhisperModel::Base,
            "baseen" | "base_en" | "base-en" => WhisperModel::BaseEn,
            "small" => WhisperModel::Small,
            "smallen" | "small_en" | "small-en" => WhisperModel::SmallEn,
            "medium" => WhisperModel::Medium,
            "mediumen" | "medium_en" | "medium-en" => WhisperModel::MediumEn,
            "largev1" | "large_v1" | "large-v1" => WhisperModel::LargeV1,
            "largev2" | "large_v2" | "large-v2" => WhisperModel::LargeV2,
            "largev3" | "large_v3" | "large-v3" => WhisperModel::LargeV3,
            "largev3turbo" | "large_v3_turbo" | "large-v3-turbo" => WhisperModel::LargeV3Turbo,
            _ => WhisperModel::Base,
        };

        app.path().app_data_dir().ok().map(|app_data_dir| {
            let models_dir = app_data_dir.join("whisper-models");
            // Best-effort; if it fails we'll still return a path and LocalWhisperProvider
            // will error clearly if the model doesn't exist.
            let _ = std::fs::create_dir_all(&models_dir);
            models_dir.join(model.filename())
        })
    };

    let local_whisper_load_mode: String = get_setting_from_store(
        app,
        "local_whisper_load_mode",
        default_values::DEFAULT_LOCAL_WHISPER_LOAD_MODE.to_string(),
    );

    let config = pipeline::PipelineConfig {
        model_selection_error: model_selection_error.clone(),
        model_selections: model_selections.clone(),
        input_device_name,

        hot_mic_enabled,
        hot_mic_pre_roll_ms,
        mic_auto_recover_enabled,

        stt_provider,
        stt_api_key,
        stt_api_keys,
        managed_inference_enabled: false,
        managed_stt_preferred: default_values::DEFAULT_STT_USE_MANAGED_INFERENCE,
        managed_inference_gateway_url: None,
        managed_inference_access_token: None,
        managed_inference_fallback_stt_provider: None,
        managed_inference_fallback_llm_provider: None,
        stt_model,
        stt_language,
        stt_input_mode: loaded_model_settings.stt_input_mode,
        stt_transcription_prompt,
        stt_vocabulary: get_setting_from_store(app, "stt_vocabulary", Default::default()),
        whisper_server_base_url,
        max_duration_secs: 300.0,
        retry_config: stt::RetryConfig::default(),
        vad_config: vad_settings.to_vad_auto_stop_config(),
        transcription_timeout: Duration::from_secs_f64(stt_timeout_seconds),
        max_recording_bytes: 50 * 1024 * 1024, // 50MB

        proxy_settings,

        quiet_audio_gate_enabled,
        quiet_audio_min_duration_secs,
        quiet_audio_rms_dbfs_threshold,
        quiet_audio_peak_dbfs_threshold,

        noise_gate_threshold_dbfs,

        audio_downmix_to_mono,
        audio_resample_to_16khz,
        audio_highpass_enabled,
        audio_agc_enabled,
        audio_noise_suppression_enabled,

        quiet_audio_require_speech,

        llm_config: llm::LlmConfig {
            model_selections: model_selections.clone(),
            selection_error: model_selection_error,
            selection: model_selections
                .get(&crate::model_selection::ModelAction::Rewrite)
                .cloned(),
            custom_providers: crate::custom_providers::load(app),
            enabled: llm_enabled,
            provider: llm_provider_effective,
            api_key: llm_api_key,
            model: llm_model_effective,
            ollama_url,
            openai_reasoning_effort,
            gemini_thinking_budget,
            gemini_thinking_level,
            anthropic_thinking_budget,
            prompts: base_prompts,
            program_prompt_profiles,
            ..Default::default()
        },
        llm_api_keys,

        ocr_config: pipeline::OcrConfig {
            base_url: ocr_base_url,
            model: ocr_model,
            auth_mode: ocr_auth_mode,
            prompt: ocr_prompt,
            max_tokens: ocr_max_tokens,
            temperature: ocr_temperature,
            top_p: ocr_top_p,
            request_timeout_ms: ocr_request_timeout_ms,
            context_max_chars: ocr_context_max_chars as usize,
            rewrite_mode: rewrite_active_window_ocr_mode,
            quick_replace_mode: quick_replace_active_window_ocr_mode,
            quick_ask_mode: quick_ask_active_window_ocr_mode,
            auto_capture_timing: ocr_auto_capture_timing,
            hallucination_protection: ocr_hallucination_protection,
            hallucination_threshold: ocr_hallucination_threshold,
            resize_max_dimension: ocr_resize_max_dimension,
            resize_filter: ocr_resize_filter,
        },

        // Allow providers to enrich the active RequestLog with request/response payloads.
        request_log_store: app
            .try_state::<RequestLogStore>()
            .map(|s| s.inner().clone()),

        #[cfg(feature = "local-whisper")]
        whisper_model_path,

        local_whisper_load_mode,

        stt_live_output: get_setting_from_store(
            app,
            "stt_live_output",
            default_values::DEFAULT_STT_LIVE_OUTPUT,
        ),
        stt_simulated_streaming: get_setting_from_store(
            app,
            "stt_simulated_streaming",
            default_values::DEFAULT_STT_SIMULATED_STREAMING,
        ),
    };

    log::info!(
        "Initializing pipeline with STT provider: {}, VAD enabled: {}",
        config.stt_provider,
        config.vad_config.enabled
    );

    let pipeline = pipeline::SharedPipeline::new(config);
    pipeline.set_app_handle(app.clone());
    pipeline
}

#[cfg(desktop)]
pub(crate) fn initialize_request_log_store(app: &AppHandle) {
    let retention: RequestLogsRetentionConfig =
        settings_view::read_request_logs_retention(app, SettingsReadMode::Fresh);

    let request_log_store = RequestLogStore::new_with_retention(retention);
    app.manage(request_log_store);
}

#[cfg(not(desktop))]
pub(crate) fn initialize_request_log_store(app: &AppHandle) {
    let request_log_store = RequestLogStore::new();
    app.manage(request_log_store);
}

#[cfg(desktop)]
pub(crate) fn apply_startup_retention(app: &AppHandle) {
    // Apply stats retention immediately on startup.
    // This keeps disk usage bounded even if the app is updated after long gaps.
    {
        let cfg = stats::read_stats_retention_config(app);
        if let Some(store) = app.try_state::<stats::StatsStore>() {
            let _ = store.prune(cfg);
        }
    }

    // Apply the configured history retention policy immediately so existing installs
    // don't keep more entries than the UI/backend intend.
    if let Some(history) = app.try_state::<HistoryStorage>() {
        // Safety net: if the app was closed/crashed mid-transcription, the
        // placeholder history rows would otherwise remain stuck as "in_progress".
        let _ =
            history.finalize_all_in_progress_as_error("Interrupted (app restarted)".to_string());

        let max_entries = commands::history::get_history_max_entries(app);
        let _ = history.trim_to_configured(max_entries);
    }
}
