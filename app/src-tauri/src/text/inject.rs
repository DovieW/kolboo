use arboard::Clipboard;
use enigo::{Direction, Enigo, Key, Keyboard};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use crate::text::clipboard::{
    set_clipboard_text_with_barrier, set_output_clipboard_text, ClipboardRestoreGuard,
};
use crate::text::key_inject::{
    new_keyboard, release_common_modifiers_best_effort, send_paste_shortcut, PasteShortcut,
};
#[cfg(desktop)]
use tauri::AppHandle;
#[cfg(desktop)]
use tauri::Emitter;
#[cfg(desktop)]
use tauri::Manager;

#[cfg(desktop)]
use crate::events::EVENT_TRANSCRIPT_COPIED_TO_CLIPBOARD;

/// Delay between keyboard key press and release events
const KEY_EVENT_DELAY_MS: u64 = 50;

pub(crate) const WAYLAND_CLIPBOARD_FALLBACK_MESSAGE: &str =
    "Automatic text insertion is unavailable in this Wayland session; the transcript was copied to the clipboard instead";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputDelivery {
    RequestedMode,
    ClipboardFallback,
}

// Permission dialogs and queued main-thread work can outlive a dictation. Never
// insert its text into the next session's target after delayed approval.
#[cfg(desktop)]
struct OutputLease {
    pipeline: Option<crate::pipeline::SharedPipeline>,
    epoch: Option<u64>,
    target: Option<Arc<super::live_target::LiveOutputTarget>>,
}

#[cfg(desktop)]
impl OutputLease {
    fn capture(app: &AppHandle) -> Self {
        let pipeline = app
            .try_state::<crate::pipeline::SharedPipeline>()
            .map(|pipeline| (*pipeline).clone());
        let epoch = pipeline
            .as_ref()
            .and_then(|pipeline| pipeline.session_epoch());
        Self {
            pipeline,
            epoch,
            target: None,
        }
    }

    fn ensure_current(&self) -> Result<(), String> {
        if self
            .target
            .as_ref()
            .is_some_and(|target| !target.is_current())
        {
            return Err(
                "Live text output stopped because its focused target changed or became unavailable"
                    .into(),
            );
        }
        match &self.pipeline {
            Some(pipeline) => validate_output_epoch(self.epoch, pipeline.session_epoch()),
            None => Ok(()),
        }
    }
}

fn validate_output_epoch(expected: Option<u64>, current: Option<u64>) -> Result<(), String> {
    if expected.is_some() && expected == current {
        Ok(())
    } else {
        Err("Text output was superseded by a newer recording session".into())
    }
}

/// Global lock to ensure we never run multiple output injections concurrently.
///
/// Without this, two overlapping "type/paste" operations can interleave key events and
/// produce dropped/mangled text in target applications.
static OUTPUT_INJECTION_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn output_injection_lock() -> &'static Mutex<()> {
    OUTPUT_INJECTION_LOCK.get_or_init(|| Mutex::new(()))
}

fn maybe_hit_enter(enigo: &mut Enigo, hit_enter: bool) -> Result<(), String> {
    if !hit_enter {
        return Ok(());
    }

    // Small delay to avoid racing the paste keystroke.
    thread::sleep(Duration::from_millis(KEY_EVENT_DELAY_MS));

    enigo
        .key(Key::Return, Direction::Click)
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn press_enter_after_verified_windows_paste(
    session: &OutputSession,
    initial: Option<&crate::windows_uia::types::WindowsTextTargetSnapshot>,
) -> Result<(), String> {
    run_with_output_injection_lock(|| {
        let current = crate::windows_uia::snapshot::capture_focused_snapshot()?;
        if !initial.is_some_and(|initial| {
            crate::windows_uia::target_match::target_matches(initial, &current)
        }) || current.is_password == Some(true)
        {
            return Err(
                "Enter was skipped because the paste target changed or could not be verified"
                    .into(),
            );
        }
        session.ensure_current()?;
        new_keyboard()?
            .key(Key::Return, Direction::Click)
            .map_err(|error| error.to_string())
    })
}

/// Output mode for transcribed text
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum OutputMode {
    /// Copy to clipboard and simulate Ctrl+V/Cmd+V, then restore clipboard
    #[default]
    Paste,
    /// Paste and keep in clipboard (no restore)
    PasteAndClipboard,
    /// Just copy to clipboard (no paste)
    Clipboard,
    // NOTE: Keystrokes mode was removed/disabled due to reliability issues across targets.
}

impl OutputMode {
    pub fn from_str(s: &str) -> Self {
        match s {
            "paste" => OutputMode::Paste,
            "paste_and_clipboard" => OutputMode::PasteAndClipboard,
            "clipboard" => OutputMode::Clipboard,
            // Legacy/disabled values: map to paste so existing settings.json doesn't break.
            "keystrokes" => OutputMode::Paste,
            "keystrokes_and_clipboard" => OutputMode::Paste,
            // Handle legacy value
            "auto_paste" => OutputMode::Paste,
            _ => OutputMode::Paste,
        }
    }
}

/// Output text with explicit control over whether we read/restore the previous clipboard.
///
/// - When `preserve_clipboard` is true, Paste mode will save+restore the previous *text* clipboard
///   value when safe.
/// - When false, Paste mode will never read the clipboard and will not attempt any restore.
pub fn output_text_with_mode_options(
    text: &str,
    mode: OutputMode,
    hit_enter: bool,
    preserve_clipboard: bool,
    shortcut: PasteShortcut,
) -> Result<(), String> {
    let _guard = output_injection_lock()
        .lock()
        .map_err(|_| "Output lock poisoned".to_string())?;

    match mode {
        OutputMode::Paste => {
            type_text_blocking_with_options(text, hit_enter, preserve_clipboard, shortcut)
        }
        OutputMode::PasteAndClipboard => paste_and_keep_clipboard(text, hit_enter, shortcut),
        OutputMode::Clipboard => copy_to_clipboard(text),
    }
}

#[cfg(desktop)]
fn output_text_with_app_and_lease(
    app: &AppHandle,
    text: &str,
    mode: OutputMode,
    hit_enter: bool,
    preserve_clipboard: bool,
    shortcut: PasteShortcut,
    lease: &OutputLease,
) -> Result<OutputDelivery, String> {
    let automatic_insertion_requested = !matches!(mode, OutputMode::Clipboard);
    if crate::platform_capabilities::should_use_clipboard_fallback(automatic_insertion_requested) {
        let _guard = output_injection_lock()
            .lock()
            .map_err(|_| "Output lock poisoned".to_string())?;
        #[cfg(target_os = "linux")]
        if tauri::async_runtime::block_on(super::wayland_input::send_shortcut(
            app,
            super::wayland_input::InputShortcut::Paste(shortcut),
            hit_enter,
            || {
                lease.ensure_current()?;
                copy_to_clipboard(text)
            },
        ))
        .is_ok()
        {
            return Ok(OutputDelivery::RequestedMode);
        }
        lease.ensure_current()?;
        copy_to_clipboard(text)?;
        let _ = app.emit(EVENT_TRANSCRIPT_COPIED_TO_CLIPBOARD, ());
        log::warn!("{}", WAYLAND_CLIPBOARD_FALLBACK_MESSAGE);

        if let Some(log_store) = app.try_state::<crate::request_log::RequestLogStore>() {
            log_store.with_current(|request_log| {
                request_log.warn(WAYLAND_CLIPBOARD_FALLBACK_MESSAGE);
            });
        }

        return Ok(OutputDelivery::ClipboardFallback);
    }

    lease.ensure_current()?;
    output_text_with_mode_options(text, mode, hit_enter, preserve_clipboard, shortcut)?;
    Ok(OutputDelivery::RequestedMode)
}

/// Native input may wait for a compositor dialog or key delivery: never block
/// a Tokio executor. macOS keyboard APIs must remain on the main thread.
#[cfg(desktop)]
pub(crate) async fn output_text_with_app_async(
    app: AppHandle,
    text: String,
    mode: OutputMode,
    hit_enter: bool,
    preserve_clipboard: bool,
    shortcut: PasteShortcut,
) -> Result<OutputDelivery, String> {
    let lease = OutputLease::capture(&app);
    dispatch_output(
        app,
        text,
        mode,
        hit_enter,
        preserve_clipboard,
        shortcut,
        lease,
    )
    .await
}

#[cfg(desktop)]
pub(crate) async fn capture_live_output_target(
    app: &AppHandle,
) -> Option<Arc<super::live_target::LiveOutputTarget>> {
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.run_on_main_thread(move || {
            let _ = tx.send(super::live_target::LiveOutputTarget::capture().map(Arc::new));
        })
        .ok()?;
        rx.await.ok().flatten()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        tauri::async_runtime::spawn_blocking(|| {
            super::live_target::LiveOutputTarget::capture().map(Arc::new)
        })
        .await
        .ok()
        .flatten()
    }
}

#[cfg(desktop)]
pub(crate) struct LiveOutputLease {
    pub(crate) pipeline: crate::pipeline::SharedPipeline,
    pub(crate) epoch: u64,
    pub(crate) target: Arc<super::live_target::LiveOutputTarget>,
}

#[cfg(desktop)]
#[derive(Clone)]
pub(crate) struct OutputSession {
    pub(crate) pipeline: crate::pipeline::SharedPipeline,
    pub(crate) epoch: Option<u64>,
}

#[cfg(desktop)]
impl OutputSession {
    pub(crate) fn ensure_current(&self) -> Result<(), String> {
        validate_output_epoch(self.epoch, self.pipeline.session_epoch())
    }
}

#[cfg(desktop)]
pub(crate) async fn output_text_for_session_async(
    app: AppHandle,
    text: String,
    intent: crate::core::output_settings::ResolvedOutputIntent,
    session: &OutputSession,
) -> Result<OutputDelivery, String> {
    dispatch_output(
        app,
        text,
        intent.mode(),
        intent.hit_enter(),
        !intent.clipboard_privacy_mode(),
        intent.paste_shortcut(),
        OutputLease {
            pipeline: Some(session.pipeline.clone()),
            epoch: session.epoch,
            target: None,
        },
    )
    .await
}

#[cfg(desktop)]
pub(crate) async fn output_live_text_with_app_async(
    app: AppHandle,
    text: String,
    mode: OutputMode,
    hit_enter: bool,
    shortcut: PasteShortcut,
    lease: &LiveOutputLease,
) -> Result<OutputDelivery, String> {
    dispatch_output(
        app,
        text,
        mode,
        hit_enter,
        false,
        shortcut,
        OutputLease {
            pipeline: Some(lease.pipeline.clone()),
            epoch: Some(lease.epoch),
            target: Some(lease.target.clone()),
        },
    )
    .await
}

#[cfg(desktop)]
async fn dispatch_output(
    app: AppHandle,
    text: String,
    mode: OutputMode,
    hit_enter: bool,
    preserve_clipboard: bool,
    shortcut: PasteShortcut,
    lease: OutputLease,
) -> Result<OutputDelivery, String> {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    {
        tauri::async_runtime::spawn_blocking(move || {
            output_text_with_app_and_lease(
                &app,
                &text,
                mode,
                hit_enter,
                preserve_clipboard,
                shortcut,
                &lease,
            )
        })
        .await
        .map_err(|_| "Text output worker failed".to_string())?
    }
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let dispatch = app.clone();
        dispatch
            .run_on_main_thread(move || {
                let _ = tx.send(output_text_with_app_and_lease(
                    &app,
                    &text,
                    mode,
                    hit_enter,
                    preserve_clipboard,
                    shortcut,
                    &lease,
                ));
            })
            .map_err(|_| "Could not dispatch text output".to_string())?;
        rx.await
            .map_err(|_| "Text output worker failed".to_string())?
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    output_text_with_app_and_lease(
        &app,
        &text,
        mode,
        hit_enter,
        preserve_clipboard,
        shortcut,
        &lease,
    )
}

/// Copy text to clipboard and paste, keeping text in clipboard (no restore)
pub fn paste_and_keep_clipboard(
    text: &str,
    hit_enter: bool,
    shortcut: PasteShortcut,
) -> Result<(), String> {
    let mut enigo = new_keyboard()?;
    let mut clipboard = Clipboard::new().map_err(|e| e.to_string())?;

    // Verify the new clipboard text before sending a paste keystroke.
    // Even when we keep the text on the clipboard, avoid adding it to Win+V history.
    set_clipboard_text_with_barrier(&mut clipboard, text, true)?;

    // Simulate Ctrl+V / Cmd+V
    let result = send_paste_shortcut(&mut enigo, shortcut, &mut |ms| {
        thread::sleep(Duration::from_millis(ms));
    });

    // Extra safety: try to ensure no modifiers remain logically held down.
    release_common_modifiers_best_effort(&mut enigo);
    result?;

    maybe_hit_enter(&mut enigo, hit_enter)?;

    // Don't restore clipboard - keep the text there
    log::info!("Pasted {} chars (kept in clipboard)", text.len());
    Ok(())
}

/// Copy text to clipboard only (no paste)
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    // Linux clipboards are owner-served, so the shared helper retains the owner instead of
    // dropping it as soon as this function returns. Other platforms complete the copy normally.
    set_output_clipboard_text(text)?;
    log::info!("Copied {} chars to clipboard", text.len());
    Ok(())
}

/// Copy text to clipboard and emit a toast event (safe fallback UX).
#[cfg(desktop)]
pub fn copy_to_clipboard_and_notify(app: &AppHandle, text: &str) -> Result<(), String> {
    copy_to_clipboard(text)?;
    let _ = app.emit(EVENT_TRANSCRIPT_COPIED_TO_CLIPBOARD, ());
    Ok(())
}

// Keystrokes mode intentionally disabled.
// (Kept as a stub in case any legacy call sites remain in downstream forks.)
#[allow(dead_code)]
pub fn type_as_keystrokes(_text: &str) -> Result<(), String> {
    Err("Keystrokes output mode is disabled".to_string())
}

/// Best-effort keystrokes fallback (used by Windows UIA insertion ladder).
pub fn type_text_as_keystrokes(text: &str) -> Result<(), String> {
    let _guard = output_injection_lock()
        .lock()
        .map_err(|_| "Output lock poisoned".to_string())?;

    let mut enigo = new_keyboard()?;
    for ch in text.chars() {
        enigo
            .key(Key::Unicode(ch), Direction::Click)
            .map_err(|e| e.to_string())?;
    }

    release_common_modifiers_best_effort(&mut enigo);
    Ok(())
}

pub fn type_text_blocking_with_options(
    text: &str,
    hit_enter: bool,
    preserve_clipboard: bool,
    shortcut: PasteShortcut,
) -> Result<(), String> {
    // Wayland must use the app-owned portal path. Validate the native backend
    // before touching the clipboard, including callers bypassing that wrapper.
    let mut enigo = new_keyboard()?;
    let mut clipboard = Clipboard::new().map_err(|e| e.to_string())?;

    // Save previous clipboard content (text only). If the previous clipboard isn't text,
    // don't try to "restore" it as an empty string.
    let previous: Option<String> = if preserve_clipboard {
        clipboard.get_text().ok()
    } else {
        None
    };

    // RAII restore guard so errors/early-returns still attempt to restore when safe.
    let mut restore_guard = ClipboardRestoreGuard::new(previous, text, preserve_clipboard);

    // Set new text and wait for it to become visible to readers (best-effort).
    // In the default "Paste" mode, we restore the clipboard afterwards, so on Windows we also
    // try to exclude the injected text from the OS clipboard history.
    set_clipboard_text_with_barrier(&mut clipboard, text, true)?;

    // Simulate Ctrl+V / Cmd+V
    let result = send_paste_shortcut(&mut enigo, shortcut, &mut |ms| {
        thread::sleep(Duration::from_millis(ms));
    });

    // Extra safety: try to ensure no modifiers remain logically held down.
    release_common_modifiers_best_effort(&mut enigo);
    result?;

    restore_guard.mark_paste_sent();

    maybe_hit_enter(&mut enigo, hit_enter)?;

    Ok(())
}

pub fn run_with_output_injection_lock<T>(
    work: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let _guard = output_injection_lock()
        .lock()
        .map_err(|_| "Output lock poisoned".to_string())?;
    work()
}

#[cfg(test)]
#[path = "tests/output_ownership.rs"]
mod output_ownership_tests;
