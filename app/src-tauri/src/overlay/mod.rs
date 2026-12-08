use std::sync::atomic::Ordering;

use tauri::{App, AppHandle, Emitter, Manager};
use tauri_utils::config::BackgroundThrottlingPolicy;

use crate::commands;
use crate::events;
use crate::get_setting_from_store;
use crate::pipeline;

#[cfg(desktop)]
mod frames;
pub(crate) mod layout;
#[cfg(target_os = "linux")]
pub(crate) mod native_hover;
#[cfg(target_os = "linux")]
pub(crate) mod native_quick_ask;
#[cfg(target_os = "linux")]
pub(crate) mod native_recording;

/// Unknown/busy/error state must not lose its recording or error indicator.
/// An explicit Never preference remains authoritative even during capture.
pub(crate) fn may_hide(mode: &str, state: Option<pipeline::PipelineState>) -> bool {
    mode == "never" || (mode == "recording_only" && state == Some(pipeline::PipelineState::Idle))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverlayWindowPreset {
    Overlay,
    Hover,
    QuickAsk,
}

impl OverlayWindowPreset {
    fn label(self) -> &'static str {
        match self {
            Self::Overlay => "overlay",
            Self::Hover => "overlay_hover",
            Self::QuickAsk => "quick_ask",
        }
    }

    fn html_path(self) -> &'static str {
        match self {
            Self::Overlay => "overlay.html",
            Self::Hover => "overlay-hover.html",
            Self::QuickAsk => "quick-ask.html",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Overlay => "Kolboo Overlay",
            Self::Hover => "Kolboo Presets",
            Self::QuickAsk => "Kolboo Quick Ask",
        }
    }

    fn size(self) -> (f64, f64) {
        match self {
            Self::Overlay => (48.0, 48.0),
            Self::Hover => (320.0, 220.0),
            Self::QuickAsk => (520.0, 340.0),
        }
    }

    fn visible(self) -> bool {
        // Position and size every utility window before its first show. This
        // prevents a startup flash at the window manager's default location.
        false
    }

    fn focusable(self) -> bool {
        match self {
            Self::QuickAsk => true,
            Self::Overlay | Self::Hover => false,
        }
    }
}

fn overlay_window_builder<'a, R: tauri::Runtime, M: tauri::Manager<R>>(
    app: &'a M,
    label: &str,
    html_path: &str,
    title: &str,
    (width, height): (f64, f64),
    visible: bool,
    focusable: bool,
) -> tauri::webview::WebviewWindowBuilder<'a, R, M> {
    tauri::WebviewWindowBuilder::new(app, label, tauri::WebviewUrl::App(html_path.into()))
        .title(title)
        .inner_size(width, height)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .focusable(focusable)
        .accept_first_mouse(true)
        .visible(visible)
        .visible_on_all_workspaces(true)
        .background_throttling(BackgroundThrottlingPolicy::Disabled)
}

fn overlay_window_builder_preset<'a, R: tauri::Runtime, M: tauri::Manager<R>>(
    app: &'a M,
    preset: OverlayWindowPreset,
) -> tauri::webview::WebviewWindowBuilder<'a, R, M> {
    let builder = overlay_window_builder(
        app,
        preset.label(),
        preset.html_path(),
        preset.title(),
        preset.size(),
        preset.visible(),
        preset.focusable(),
    );

    match preset {
        OverlayWindowPreset::QuickAsk => builder.focused(true),
        _ => builder,
    }
}

/// Advertise the overlay as a fullscreen-safe notification where supported.
///
/// `_KDE_NET_WM_WINDOW_TYPE_CRITICAL_NOTIFICATION` is intentionally listed
/// first: KWin places ordinary notifications below active fullscreen windows,
/// while its critical-notification layer is defined to remain above them. The
/// standard EWMH type follows it so non-KDE window managers can ignore the
/// unknown KDE atom and use the portable fallback.
#[cfg(target_os = "linux")]
fn apply_linux_overlay_window_type(surface: &gdk::Window, preset: OverlayWindowPreset) {
    let property = gdk::Atom::intern("_NET_WM_WINDOW_TYPE");
    let atom_type = gdk::Atom::intern("ATOM");
    let mut types =
        vec![gdk::Atom::intern("_KDE_NET_WM_WINDOW_TYPE_CRITICAL_NOTIFICATION").value() as _];
    let portable_type = match preset {
        OverlayWindowPreset::Overlay => "_NET_WM_WINDOW_TYPE_NOTIFICATION",
        OverlayWindowPreset::Hover | OverlayWindowPreset::QuickAsk => "_NET_WM_WINDOW_TYPE_UTILITY",
    };
    types.push(gdk::Atom::intern(portable_type).value() as _);
    types.push(gdk::Atom::intern("_NET_WM_WINDOW_TYPE_NORMAL").value() as _);

    gdk::property_change(
        surface,
        &property,
        &atom_type,
        32,
        gdk::PropMode::Replace,
        gdk::ChangeData::ULongs(&types),
    );
}

/// Apply Linux window-manager hints at the native map boundary.
///
/// GTK can accept `keep_above` while a hidden window is being built, but some
/// X11/XWayland window managers do not persist that request when the window is
/// subsequently mapped. Reasserting it from the map signal gives the window
/// manager a realized surface to update, while `raise` changes stacking without
/// activating the non-focusable recording overlay.
#[cfg(target_os = "linux")]
fn configure_linux_overlay_stacking(
    window: &tauri::WebviewWindow,
    preset: OverlayWindowPreset,
) -> tauri::Result<()> {
    use gtk::prelude::Cast;
    let gtk_window = window.gtk_window()?;
    configure_gtk_overlay_stacking(gtk_window.upcast_ref(), preset);
    Ok(())
}

#[cfg(target_os = "linux")]
fn configure_gtk_overlay_stacking(gtk_window: &gtk::Window, preset: OverlayWindowPreset) {
    use gtk::prelude::{GtkWindowExt, WidgetExt};

    let accepts_focus = preset.focusable();
    let type_hint = match preset {
        OverlayWindowPreset::Overlay => gdk::WindowTypeHint::Notification,
        OverlayWindowPreset::Hover | OverlayWindowPreset::QuickAsk => gdk::WindowTypeHint::Utility,
    };

    gtk_window.set_type_hint(type_hint);
    gtk_window.set_keep_above(true);
    gtk_window.set_accept_focus(accepts_focus);
    gtk_window.set_focus_on_map(accepts_focus);
    if let Some(surface) = gtk_window.window() {
        apply_linux_overlay_window_type(&surface, preset);
    }
    gtk_window.connect_realize(move |gtk_window| {
        if let Some(surface) = gtk_window.window() {
            apply_linux_overlay_window_type(&surface, preset);
        }
    });
    gtk_window.connect_map(move |gtk_window| {
        gtk_window.set_keep_above(true);
        gtk_window.set_accept_focus(accepts_focus);
        gtk_window.set_focus_on_map(accepts_focus);
        if let Some(surface) = gtk_window.window() {
            apply_linux_overlay_window_type(&surface, preset);
            surface.set_keep_above(true);
            surface.raise();
        }
    });
}

/// Backend-driven overlay waveform publisher.
///
/// Bridge the engine's typed frames into the legacy overlay. The sampler itself
/// does not depend on the webview or the Tauri event bus.
#[cfg(desktop)]
pub(crate) fn spawn_overlay_waveform_publisher(app: &AppHandle) {
    #[cfg(target_os = "linux")]
    if native_recording::installed(app) {
        // GTK draws from the shared meter only while the recording widget is mapped.
        return;
    }

    let app = app.clone();
    let (phase, levels, waveform) = app
        .state::<pipeline::SharedPipeline>()
        .presentation_sources();
    tauri::async_runtime::spawn(frames::drive_waveform(
        phase,
        move || levels.snapshot(),
        move || waveform.snapshot(),
        move |payload| publish_overlay_frame(&app, payload),
    ));
}

#[cfg(desktop)]
pub(crate) fn publish_overlay_frame(app: &AppHandle, payload: crate::OverlayAudioLevelPayload) {
    if let Some(overlay) = app.get_webview_window("overlay") {
        let _ = overlay.emit(events::EVENT_OVERLAY_AUDIO_LEVEL, payload);
    } else {
        let _ = app.emit(events::EVENT_OVERLAY_AUDIO_LEVEL, payload);
    }
}

/// Construct a utility page only when requested. Call from a worker/async
/// command: synchronous event-handler construction can deadlock on Windows.
fn ensure_utility_window(
    app: &AppHandle,
    preset: OverlayWindowPreset,
    creating: &std::sync::atomic::AtomicBool,
    ready: &std::sync::atomic::AtomicU64,
) -> Result<tauri::WebviewWindow, Box<dyn std::error::Error + Send + Sync>> {
    if creating.swap(true, Ordering::SeqCst) {
        return Err("Utility window creation already in progress".into());
    }
    if let Some(window) = app.get_webview_window(preset.label()) {
        if preset == OverlayWindowPreset::Hover {
            report_hover_creation_result(app, true);
        }
        creating.store(false, Ordering::SeqCst);
        return Ok(window);
    }
    ready.store(0, Ordering::SeqCst);
    let result = build_utility_window(app, preset);
    if preset == OverlayWindowPreset::Hover {
        report_hover_creation_result(app, result.is_ok());
    }
    creating.store(false, Ordering::SeqCst);
    result
}

fn report_hover_creation_result(app: &AppHandle, succeeded: bool) -> bool {
    let state = app.state::<crate::state::AppState>();
    let reported = &state.overlay_hover_failure_reported;
    if succeeded {
        reported.store(false, Ordering::SeqCst);
        return false;
    }
    if reported.swap(true, Ordering::SeqCst) {
        return false;
    }
    crate::runtime_diagnostics::record(crate::runtime_diagnostics::Event::Failure(
        crate::runtime_diagnostics::Failure::PresetWindow,
    ));
    log::warn!("Preset window unavailable; hovering again can retry");
    true
}

fn build_utility_window(
    app: &AppHandle,
    preset: OverlayWindowPreset,
) -> Result<tauri::WebviewWindow, Box<dyn std::error::Error + Send + Sync>> {
    let window = overlay_window_builder_preset(app, preset).build()?;
    configure_utility_window(window, preset)
}

fn configure_utility_window(
    window: tauri::WebviewWindow,
    preset: OverlayWindowPreset,
) -> Result<tauri::WebviewWindow, Box<dyn std::error::Error + Send + Sync>> {
    #[cfg(target_os = "linux")]
    {
        // Build on the caller's worker, but GTK/GDK objects may only be used
        // on the initialized GUI thread. No GUI callback waits for this worker.
        let (sent, received) = std::sync::mpsc::sync_channel(1);
        let native = window.clone();
        window.run_on_main_thread(move || {
            let result = configure_linux_overlay_stacking(&native, preset);
            if result.is_err() {
                let _ = native.destroy();
            }
            let _ = sent.send(result);
        })?;
        received.recv()??;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = preset;
    Ok(window)
}

#[cfg(any(test, not(target_os = "linux")))]
pub(crate) fn ensure_hover_window(
    app: &AppHandle,
) -> Result<tauri::WebviewWindow, Box<dyn std::error::Error + Send + Sync>> {
    let state = app.state::<crate::state::AppState>();
    ensure_utility_window(
        app,
        OverlayWindowPreset::Hover,
        &state.overlay_hover_creating,
        &state.overlay_hover_frontend_ready_at_ms,
    )
}

pub(crate) fn ensure_quick_ask_window(
    app: &AppHandle,
) -> Result<tauri::Window, Box<dyn std::error::Error + Send + Sync>> {
    #[cfg(target_os = "linux")]
    return native_quick_ask::ensure_window(app);

    #[cfg(not(target_os = "linux"))]
    {
        let state = app.state::<crate::state::AppState>();
        ensure_utility_window(
            app,
            OverlayWindowPreset::QuickAsk,
            &state.quick_ask_window_creating,
            &state.quick_ask_frontend_ready_at_ms,
        )
        .map(|window| window.as_ref().window())
    }
}

/// Set up the latency-sensitive recording indicator before the first hotkey.
pub(crate) fn create_overlay_windows(app: &App) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "linux")]
    return native_recording::create(app);

    #[cfg(not(target_os = "linux"))]
    create_webview_overlay(app)
}

#[cfg(any(test, not(target_os = "linux")))]
pub(crate) fn create_webview_overlay(app: &App) -> Result<(), Box<dyn std::error::Error>> {
    // Create overlay window
    let overlay = overlay_window_builder_preset(app, OverlayWindowPreset::Overlay).build()?;

    #[cfg(target_os = "linux")]
    {
        configure_linux_overlay_stacking(&overlay, OverlayWindowPreset::Overlay)?;
        native_hover::follow_parent_visibility(app.handle(), &overlay.gtk_window()?);
    }

    #[cfg(target_os = "linux")]
    {
        let desktop_scale = crate::platform_capabilities::current_linux_desktop_scale();
        *app.state::<crate::state::AppState>()
            .overlay_linux_desktop_scale
            .lock()
            .map_err(|_| "Overlay desktop scale lock poisoned")? = desktop_scale;
        log::info!(
            "Linux overlay desktop scale: {:?} (native_window_scale={})",
            desktop_scale,
            overlay.scale_factor().unwrap_or(1.0)
        );
    }

    // On macOS, convert to NSPanel for better fullscreen app behavior
    #[cfg(target_os = "macos")]
    {
        use tauri_nspanel::{CollectionBehavior, PanelLevel, WebviewWindowExt};
        match overlay.to_panel::<crate::OverlayPanel>() {
            Ok(panel) => {
                // Configure panel to float above fullscreen apps
                panel.set_level(PanelLevel::ScreenSaver.value());
                panel.set_floating_panel(true);

                // Set collection behavior to appear on all spaces including fullscreen
                let behavior = CollectionBehavior::new()
                    .can_join_all_spaces()
                    .full_screen_auxiliary();
                panel.set_collection_behavior(behavior.value());

                // Set style mask to non-activating panel
                let style = tauri_nspanel::StyleMask::empty().nonactivating_panel();
                panel.set_style_mask(style.value());

                log::info!("[NSPanel] Successfully converted overlay to NSPanel");
            }
            Err(e) => {
                log::error!("[NSPanel] Failed to convert overlay to NSPanel: {:?}", e);
            }
        }
    }

    // Set initial overlay visibility based on saved settings
    let overlay_mode: String =
        get_setting_from_store(app.handle(), "overlay_mode", "recording_only".to_string());
    let initial_layout = if overlay_mode == "recording_only" {
        layout::WidgetLayout::Expanded
    } else {
        layout::WidgetLayout::Compact
    };
    if let Err(e) = commands::overlay::apply_overlay_layout(app.handle(), initial_layout) {
        log::warn!("Failed to lay out overlay at startup: {}", e);
    }

    match overlay_mode.as_str() {
        "never" | "recording_only" => {
            let _ = overlay.hide();
        }
        _ => {
            let _ = overlay.show();
        }
    }

    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
