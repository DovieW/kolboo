use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(desktop)]
use std::sync::Mutex;

#[cfg(desktop)]
use std::collections::VecDeque;

#[cfg(desktop)]
use std::sync::Arc;

#[cfg(desktop)]
use tokio_util::sync::CancellationToken;

#[cfg(desktop)]
use crate::windows_uia::types::WindowsTextContextSource;

#[derive(Default)]
pub struct AppState {
    /// Nonblocking ownership of on-demand native window construction. Never
    /// wait for a creator: Wry may itself be waiting for the GUI thread.
    pub main_window_creating: AtomicBool,
    pub overlay_hover_creating: AtomicBool,
    pub quick_ask_window_creating: AtomicBool,
    /// One content-free failure report per window-creation/presentation episode.
    pub main_window_failure_reported: AtomicBool,
    pub overlay_hover_failure_reported: AtomicBool,
    /// Requested hover visibility survives its first asynchronous page load.
    pub overlay_hover_requested: AtomicBool,
    /// Worker-only lock. GUI callbacks never take it: Wry native operations
    /// synchronously dispatch back to that thread.
    pub overlay_hover_lifecycle_lock: std::sync::Mutex<()>,
    /// Tracks if currently recording (for both toggle and hold modes)
    pub is_recording: AtomicBool,
    /// Monotonic token bumped every time we *show* the overlay window.
    ///
    /// Used to guard delayed-hide fallbacks against races where a previous session schedules
    /// a hide, but a new recording/error shows the overlay before that timer fires.
    pub overlay_visibility_epoch: AtomicU64,

    /// Semantic layout currently requested for the main overlay.
    ///
    /// Rust owns the corresponding native size and position. The frontend only
    /// asks for compact or expanded, which avoids competing geometry writers.
    pub overlay_expanded: AtomicBool,

    /// Serializes native overlay size/position transactions so a rapid state
    /// transition cannot interleave two layouts.
    #[cfg(desktop)]
    pub overlay_layout_lock: Mutex<()>,

    /// Last complete physical rectangle submitted to the native window system.
    /// Repeated frontend state notifications with the same target are ignored.
    #[cfg(desktop)]
    pub overlay_last_applied_rect: Mutex<Option<(i32, i32, u32, u32)>>,

    /// Fractional desktop UI scale reported through GTK/XSettings on Linux.
    ///
    /// XWayland exposes an integer native window scale (often 1) even when the
    /// compositor uses fractional scaling. Retaining the desktop scale lets the
    /// overlay preserve its intended logical size without abandoning absolute
    /// X11 placement.
    #[cfg(target_os = "linux")]
    pub overlay_linux_desktop_scale: Mutex<Option<f64>>,

    /// Monotonic token bumped every time we show/refresh the overlay hover window.
    /// Used to cancel delayed-hide timers when the pointer moves between windows.
    pub overlay_hover_epoch: AtomicU64,
    /// Unix millis when the overlay frontend last reported ready.
    pub overlay_frontend_ready_at_ms: AtomicU64,
    /// Unix millis when the overlay hover frontend last reported ready.
    pub overlay_hover_frontend_ready_at_ms: AtomicU64,
    /// Unix millis when the Quick Ask frontend last reported ready.
    pub quick_ask_frontend_ready_at_ms: AtomicU64,
    /// Tracks whether we toggled MediaPlayPause when recording started.
    /// Used to restore playback when recording ends.
    pub play_pause_toggled: AtomicBool,
    /// Tracks if PTT key is currently held down (for hold-to-record mode)
    pub ptt_key_held: AtomicBool,
    /// Tracks if paste-last key is currently held down
    pub paste_key_held: AtomicBool,
    /// Tracks if retry key is currently held down
    pub retry_key_held: AtomicBool,
    /// Tracks if quick ask key is currently held down
    pub quick_ask_key_held: AtomicBool,
    /// Tracks if quick ask toggle key is currently held down (for debouncing - action happens on release)
    pub quick_ask_toggle_key_held: AtomicBool,
    /// Tracks whether the current recording session was started as a Quick Ask.
    ///
    /// This is used to branch the stop-recording success path into an LLM answer
    /// overlay (instead of output/paste).
    pub quick_ask_session_active: AtomicBool,
    /// Tracks if toggle key is currently held down (for debouncing - action happens on release)
    pub toggle_key_held: AtomicBool,
    /// Session ownership and key press are both scoped to the active toggle epoch.
    #[cfg(desktop)]
    pub toggle_recording_epoch: Mutex<Option<u64>>,
    #[cfg(desktop)]
    pub stop_and_send_pressed_epoch: Mutex<Option<u64>>,

    /// The program prompt profile id resolved at recording start (before overlays can steal focus).
    ///
    /// Used to apply per-profile behavior consistently during stop/transcribe.
    #[cfg(desktop)]
    pub recording_session_profile_id: Mutex<Option<String>>,

    /// Monotonic id for Quick Replace selection probes.
    ///
    /// Each transcription session can kick off at most one probe.
    pub quick_replace_probe_epoch: AtomicU64,

    /// Monotonic id for Quick Ask selection probes.
    ///
    /// Each Quick Ask session can kick off at most one probe.
    pub quick_ask_probe_epoch: AtomicU64,

    /// Latest Quick Replace selection probe result (ephemeral; never persisted).
    #[cfg(desktop)]
    pub quick_replace_probe: Mutex<QuickReplaceProbe>,

    /// Latest Quick Ask selection probe result (ephemeral; never persisted).
    #[cfg(desktop)]
    pub quick_ask_probe: Mutex<QuickAskProbe>,

    /// Ephemeral Windows text target snapshot captured near recording stop.
    #[cfg(desktop)]
    pub windows_text_target_snapshot:
        Mutex<Option<crate::windows_uia::types::WindowsTextTargetSnapshot>>,
}

/// A single Quick Ask conversation turn (question + answer).
#[derive(Debug, Clone)]
pub struct QuickAskConversationTurn {
    pub question: String,
    pub answer: String,
}

/// Ephemeral Quick Ask conversation history (in-memory only).
///
/// This is managed as its own Tauri state so we can safely access it from async
/// contexts without borrowing issues.
#[derive(Clone)]
pub struct QuickAskConversationMemory {
    #[cfg(desktop)]
    inner: Arc<Mutex<VecDeque<QuickAskConversationTurn>>>,
}

impl Default for QuickAskConversationMemory {
    fn default() -> Self {
        Self {
            #[cfg(desktop)]
            inner: Arc::new(Mutex::new(VecDeque::new())),
        }
    }
}

impl QuickAskConversationMemory {
    /// Maximum number of turns retained in memory.
    ///
    /// This is independent of the UI setting (which controls how many are *sent*).
    pub const MAX_TURNS: usize = 50;

    /// Return up to the last `n` turns (oldest -> newest).
    pub fn snapshot_last(&self, n: usize) -> Vec<QuickAskConversationTurn> {
        #[cfg(desktop)]
        {
            let n = n.clamp(1, 20);
            if let Ok(history) = self.inner.lock() {
                let mut turns: Vec<QuickAskConversationTurn> =
                    history.iter().rev().take(n).cloned().collect();
                turns.reverse();
                return turns;
            }
        }

        Vec::new()
    }

    /// Push a successful Q/A turn into memory (best-effort).
    pub fn push_turn(&self, question: String, answer: String) {
        #[cfg(desktop)]
        {
            if let Ok(mut history) = self.inner.lock() {
                history.push_back(QuickAskConversationTurn { question, answer });
                while history.len() > Self::MAX_TURNS {
                    history.pop_front();
                }
            }
        }
    }
}

/// Ephemeral selection probe state used by the Quick Replace feature.
#[cfg(desktop)]
#[derive(Debug, Clone)]
pub struct QuickReplaceProbe {
    pub epoch: u64,
    pub ready: bool,
    pub selection_text: Option<String>,
    pub surrounding_text: Option<String>,
    pub source: WindowsTextContextSource,
}

#[cfg(desktop)]
impl Default for QuickReplaceProbe {
    fn default() -> Self {
        Self {
            epoch: 0,
            ready: true,
            selection_text: None,
            surrounding_text: None,
            source: WindowsTextContextSource::None,
        }
    }
}

/// Ephemeral selection probe state used by Quick Ask to capture highlighted context.
#[cfg(desktop)]
#[derive(Debug, Clone)]
pub struct QuickAskProbe {
    pub epoch: u64,
    pub ready: bool,
    pub selection_text: Option<String>,
    pub surrounding_text: Option<String>,
    pub source: WindowsTextContextSource,
}

#[cfg(desktop)]
impl Default for QuickAskProbe {
    fn default() -> Self {
        Self {
            epoch: 0,
            ready: true,
            selection_text: None,
            surrounding_text: None,
            source: WindowsTextContextSource::None,
        }
    }
}

/// Keeps the tray icon handle alive for the lifetime of the app.
///
/// On some platforms/builds, dropping the returned `TrayIcon` handle can effectively detach
/// tray callbacks even if the icon remains visible.
#[derive(Default)]
pub struct TrayKeepAlive {
    #[cfg(desktop)]
    pub tray: Mutex<Option<tauri::tray::TrayIcon<tauri::Wry>>>,
    pub(crate) refresh: TrayRefresh,
}

/// Coalesce refresh notifications without keeping a lock across native GUI
/// dispatch. The final handoff handles a notification racing worker shutdown.
#[derive(Default)]
pub(crate) struct TrayRefresh {
    dirty: std::sync::atomic::AtomicBool,
    running: std::sync::atomic::AtomicBool,
}
impl TrayRefresh {
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn is_running_for_test(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
    pub(crate) fn request(&self) -> bool {
        self.dirty.store(true, Ordering::SeqCst);
        !self.running.swap(true, Ordering::SeqCst)
    }
    pub(crate) fn begin(&self) {
        self.dirty.store(false, Ordering::SeqCst);
    }
    pub(crate) fn finish(&self) -> bool {
        self.running.store(false, Ordering::SeqCst);
        self.dirty.load(Ordering::SeqCst)
            && self
                .running
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
    }
}

/// Backend-managed microphone test meter.
///
/// This is used by the Settings UI to display a realtime input level bar so users
/// can identify which microphone is which.
#[derive(Default)]
pub struct MicTestMeterState {
    #[cfg(desktop)]
    pub inner: Mutex<MicTestMeterInner>,
}

#[cfg(desktop)]
#[derive(Default)]
pub struct MicTestMeterInner {
    /// Cancellation token for the publisher loop.
    pub cancel: Option<CancellationToken>,
    /// If the mic test temporarily overrides the pipeline capture behavior,
    /// store the previous values so we can restore on stop.
    pub restore: Option<MicTestPipelineRestore>,

    /// Monotonic session id for mic test. Bumped each time we (re)start.
    pub session_id: u64,
}

#[cfg(desktop)]
#[derive(Debug, Clone)]
pub struct MicTestPipelineRestore {
    pub hot_mic_enabled: bool,
    pub hot_mic_pre_roll_ms: u32,
    pub mic_auto_recover_enabled: bool,
    pub input_device_name: Option<String>,
}

#[cfg(desktop)]
impl TrayKeepAlive {
    pub fn set(&self, tray: tauri::tray::TrayIcon<tauri::Wry>) {
        if let Ok(mut slot) = self.tray.lock() {
            *slot = Some(tray);
        }
    }
}
