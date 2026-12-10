use super::*;

#[cfg(target_os = "linux")]
type ConfigurationBarrier = (
    std::sync::mpsc::SyncSender<()>,
    std::sync::mpsc::Receiver<()>,
);
#[cfg(target_os = "linux")]
static QUICK_ASK_CONFIGURATION_BARRIER: std::sync::Mutex<Option<ConfigurationBarrier>> =
    std::sync::Mutex::new(None);

/// Pause the real Wry factory after native registration and before GTK setup.
/// This does not replace a native operation or depend on scheduling sleeps.
#[cfg(target_os = "linux")]
pub(crate) fn pause_next_quick_ask_configuration() -> (
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::SyncSender<()>,
) {
    let (arrived, received) = std::sync::mpsc::sync_channel(1);
    let (resume, released) = std::sync::mpsc::sync_channel(1);
    let mut barrier = QUICK_ASK_CONFIGURATION_BARRIER.lock().unwrap();
    assert!(barrier.is_none());
    *barrier = Some((arrived, released));
    (received, resume)
}

#[cfg(target_os = "linux")]
pub(super) fn quick_ask_configuration_barrier(preset: OverlayWindowPreset) {
    if preset != OverlayWindowPreset::QuickAsk {
        return;
    }
    let barrier = QUICK_ASK_CONFIGURATION_BARRIER.lock().unwrap().take();
    if let Some((arrived, released)) = barrier {
        arrived.send(()).unwrap();
        released
            .recv_timeout(std::time::Duration::from_secs(8))
            .unwrap();
    }
}

#[cfg(desktop)]
mod recording_frames {
    use super::frames::drive_waveform;
    use crate::audio_capture::{AudioLevelSnapshot, AudioWaveformSnapshot};
    use crate::pipeline::{PipelineState, PresentationPhase};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::{mpsc, watch};

    fn phase(state: PipelineState, session_epoch: u64) -> PresentationPhase {
        PresentationPhase {
            state,
            session_epoch,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn waveform_waits_when_idle_primes_and_tracks_a_replaced_recording() {
        let (state, observer) = watch::channel(phase(PipelineState::Idle, 0));
        let (published, mut frames) = mpsc::unbounded_channel();
        let sequence = Arc::new(AtomicU64::new(0));
        let reads = Arc::new(AtomicU64::new(0));
        let task = tokio::spawn(drive_waveform(
            observer,
            {
                let sequence = sequence.clone();
                let reads = reads.clone();
                move || {
                    reads.fetch_add(1, Ordering::Relaxed);
                    AudioLevelSnapshot {
                        seq: sequence.load(Ordering::Relaxed),
                        rms: 0.2,
                        peak: 0.4,
                    }
                }
            },
            || AudioWaveformSnapshot {
                seq: 5,
                mins: vec![-0.25],
                maxes: vec![0.5],
            },
            move |frame| published.send(frame).unwrap(),
        ));

        tokio::time::advance(Duration::from_secs(3600)).await;
        assert_eq!(reads.load(Ordering::Relaxed), 0);
        state.send_replace(phase(PipelineState::Recording, 1));
        let first = frames.recv().await.unwrap();
        assert_eq!(first.seq, 0);
        assert_eq!(first.rms, 0.0);
        assert_eq!(first.mins, Some(vec![]));
        let primed_again = frames.recv().await.unwrap();
        assert_eq!(primed_again.seq, 0);
        assert_eq!(reads.load(Ordering::Relaxed), 3);

        sequence.store(1, Ordering::Relaxed);
        let first_audio = frames.recv().await.unwrap();
        assert_eq!(first_audio.seq, 1);
        assert_eq!(first_audio.rms, 0.2);
        assert_eq!(first_audio.peak, 0.4);
        assert_eq!(first_audio.wave_seq, Some(5));
        assert_eq!(first_audio.maxes, Some(vec![0.5]));
        let after_audio = reads.load(Ordering::Relaxed);
        tokio::time::advance(Duration::from_millis(99)).await;
        tokio::task::yield_now().await;
        assert!(reads.load(Ordering::Relaxed) > after_audio);
        assert!(frames.try_recv().is_err());

        // A UI observer can miss Idle between two transitions. A fresh
        // recording with the same first sequence must still get a frame.
        state.send_replace(phase(PipelineState::Idle, 1));
        state.send_replace(phase(PipelineState::Recording, 2));
        assert_eq!(frames.recv().await.unwrap().seq, 1);

        state.send_replace(phase(PipelineState::Transcribing, 2));
        tokio::task::yield_now().await;
        let after_recording = reads.load(Ordering::Relaxed);
        tokio::time::advance(Duration::from_secs(3600)).await;
        assert_eq!(reads.load(Ordering::Relaxed), after_recording);
        assert!(frames.try_recv().is_err());
        drop(state);
        task.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn waveform_drops_in_flight_frames_when_the_engine_changes_phase() {
        let (state, observer) = watch::channel(phase(PipelineState::Recording, 7));
        let (read, mut samples) = mpsc::unbounded_channel();
        let task = tokio::spawn(drive_waveform(
            observer,
            {
                let state = state.clone();
                move || {
                    state.send_replace(phase(PipelineState::Transcribing, 7));
                    read.send(()).unwrap();
                    AudioLevelSnapshot {
                        seq: 0,
                        rms: 0.0,
                        peak: 0.0,
                    }
                }
            },
            || unreachable!("priming must not read waveform buckets"),
            |_| panic!("stale frame should never reach the renderer"),
        ));
        samples.recv().await.unwrap();
        assert_eq!(state.borrow().state, PipelineState::Transcribing);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn waveform_can_shut_down_during_recording() {
        let (state, observer) = watch::channel(phase(PipelineState::Recording, 1));
        let (published, mut frames) = mpsc::unbounded_channel();
        let task = tokio::spawn(drive_waveform(
            observer,
            || AudioLevelSnapshot {
                seq: 0,
                rms: 0.0,
                peak: 0.0,
            },
            || unreachable!("priming must not read waveform buckets"),
            move |frame| published.send(frame).unwrap(),
        ));
        frames.recv().await.unwrap();
        drop(state);
        task.await.unwrap();
        assert!(frames.recv().await.is_none());
    }
}

#[test]
fn stale_hide_cannot_conceal_an_active_or_unknown_pipeline() {
    use crate::pipeline::PipelineState::*;
    for state in [
        None,
        Some(Recording),
        Some(Transcribing),
        Some(Routing),
        Some(Rewriting),
        Some(Error),
    ] {
        assert!(!may_hide("recording_only", state));
        assert!(!may_hide("always", state));
        assert!(may_hide("never", state));
    }
    assert!(may_hide("recording_only", Some(Idle)));
    assert!(!may_hide("always", Some(Idle)));
    assert!(!may_hide("invalid", Some(Idle)));
}

#[test]
fn overlay_window_presets_are_stable() {
    for (preset, label, html, title, size, focusable) in [
        (
            OverlayWindowPreset::Overlay,
            "overlay",
            "overlay.html",
            "Kolboo Overlay",
            (48.0, 48.0),
            false,
        ),
        (
            OverlayWindowPreset::Hover,
            "overlay_hover",
            "overlay-hover.html",
            "Kolboo Presets",
            (320.0, 220.0),
            false,
        ),
        (
            OverlayWindowPreset::QuickAsk,
            "quick_ask",
            "quick-ask.html",
            "Kolboo Quick Ask",
            (520.0, 340.0),
            true,
        ),
    ] {
        assert_eq!(preset.label(), label);
        assert_eq!(preset.html_path(), html);
        assert_eq!(preset.title(), title);
        assert_eq!(preset.size(), size);
        assert!(!preset.visible());
        assert_eq!(preset.focusable(), focusable);
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn native_utility_errors(app: &AppHandle, hover: tauri::WebviewWindow) {
    // A real duplicate-label build exercises the native error boundary without
    // replacing the implementation. Destroyed handles must fail GTK setup
    // cleanly rather than leave a partially configured utility registered.
    let duplicate = build_utility_window(app, OverlayWindowPreset::Hover);
    assert!(duplicate.is_err());
    assert!(report_hover_creation_result(app, duplicate.is_ok()));
    assert!(
        !report_hover_creation_result(app, false),
        "repeated pointer retries do not flood diagnostics"
    );
    assert!(!report_hover_creation_result(app, true));
    assert!(!app
        .state::<crate::state::AppState>()
        .overlay_hover_failure_reported
        .load(Ordering::SeqCst));
    hover.destroy().unwrap();
    let destroyed = configure_utility_window(hover, OverlayWindowPreset::Hover);
    assert!(destroyed.is_err());
    assert!(
        report_hover_creation_result(app, destroyed.is_ok()),
        "a failed native configuration is reported again after recovery"
    );
}
