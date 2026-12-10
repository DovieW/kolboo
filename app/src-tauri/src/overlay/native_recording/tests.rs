use super::*;
use std::time::{Duration, Instant};
use tauri::{Emitter, Listener};
use tauri_plugin_store::StoreExt;

#[test]
fn wave_is_visible_for_silence_and_bounded_for_signal() {
    let silent: Vec<_> = waveform_bars(100.0, 20.0, &[], &[], 0.0, 0.0).collect();
    assert_eq!(silent.len(), 25);
    assert_eq!(silent[0], (2.0, (9.35, 10.65)));
    assert_eq!(silent[24].0, 98.0);
    let mut signal = waveform_bars(100.0, 20.0, &[-2.0], &[0.5], 0.0, 0.0);
    assert_eq!(signal.next(), Some((2.0, (1.5, 18.5))));
    let invalid: Vec<_> =
        waveform_bars(100.0, 20.0, &[f32::NAN], &[f32::INFINITY], f32::NAN, 0.0).collect();
    assert_eq!(invalid, silent);
    assert_eq!(
        waveform_bars(100.0, 2.0, &[], &[], 1.0, 1.0).next(),
        Some((2.0, (1.0, 1.0)))
    );
}

#[test]
fn quiet_speech_lifts_bars_without_losing_short_peaks_or_inventing_sound() {
    let mut samples = [0.002; 64];
    samples[1] = 0.01;
    let wave: Vec<_> = waveform_bars(100.0, 28.0, &[0.0; 64], &samples, 0.0015, 0.01).collect();
    let span = |bar: (f64, (f64, f64))| bar.1 .1 - bar.1 .0;
    assert!(span(wave[1]) > 12.0, "quiet speech must be visible");
    assert!(
        span(wave[0]) > span(wave[1]),
        "short peaks survive downsampling"
    );
    assert!(
        span(
            waveform_bars(100.0, 28.0, &[0.0], &[0.0], 0.002, 0.006)
                .next()
                .unwrap()
        ) > 10.0,
        "live levels are useful before buckets arrive"
    );
    assert!(
        span(
            waveform_bars(100.0, 28.0, &[], &[], 0.0001, 0.0002)
                .next()
                .unwrap()
        ) < 2.0
    );
}

#[test]
fn only_owned_recording_phases_retain_preview_and_failure() {
    assert_eq!(phase_label(PipelineState::Error), "Recording failed");
    let mut notices = Notices {
        preview: Some((7, "Preview".into())),
        failure: Some((
            6,
            PipelineErrorPayload {
                message: "Old failure".into(),
                request_id: None,
            },
        )),
    };
    notices.sync(PresentationPhase {
        session_epoch: 7,
        state: PipelineState::Transcribing,
    });
    assert_eq!(
        notices.preview.as_ref().map(|(_, text)| text.as_str()),
        Some("Preview")
    );
    assert!(notices.failure.is_none());
    for (state, status) in [
        (PipelineState::Routing, "Choosing a preset…"),
        (PipelineState::Rewriting, "Rewriting…"),
    ] {
        assert_eq!(phase_label(state), status);
        notices.sync(PresentationPhase {
            session_epoch: 7,
            state,
        });
        assert!(notices.preview.is_none());
    }
}

fn pump(app: &mut App, label: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !condition() {
        if Instant::now() >= deadline {
            let state = VIEW.with_borrow(|view| {
                view.as_ref().map(|view| {
                    (
                        *view.phase.borrow(),
                        view.window.is_visible().ok(),
                        view.notices.failure.is_some(),
                        view.dismiss.is_visible(),
                        view.retry.is_visible(),
                    )
                })
            });
            panic!("native recording overlay: {label}; view={state:?}");
        }
        app.run_iteration(|_, _| {});
    }
}

fn check_view(check: impl FnOnce(&View) -> bool) -> bool {
    VIEW.with_borrow(|view| check(view.as_ref().unwrap()))
}

pub(crate) fn native_recording_lifecycle(app: &mut App) {
    let handle = app.handle().clone();
    let (closed, phase) = watch::channel(PresentationPhase {
        session_epoch: 0,
        state: PipelineState::Idle,
    });
    drop(closed);
    tauri::async_runtime::block_on(watch_phase(handle.clone(), phase));
    pump(app, "legacy overlay disposes its window", || {
        handle.get_window("overlay").is_none()
    });
    let store = handle.store("settings.json").unwrap();
    store.set("overlay_mode", serde_json::json!("recording_only"));
    store.set(
        "widget_position",
        serde_json::json!("invalid-fixture-anchor"),
    );
    store.set("sound_enabled", serde_json::json!(false));
    store.set("output_mode", serde_json::json!("clipboard"));
    store.set("clipboard_privacy_mode", serde_json::json!(false));
    store.set("quick_ask_enabled", serde_json::json!(false));
    store.set("quick_replace_enabled", serde_json::json!(false));
    store.set("quiet_audio_gate_enabled", serde_json::json!(false));
    crate::overlay::create_overlay_windows(app).unwrap();
    crate::overlay::spawn_overlay_waveform_publisher(&handle);
    assert!(installed(&handle) && handle.get_webview_window("overlay").is_none());
    let window = handle.get_window("overlay").unwrap();
    assert!(!window.is_visible().unwrap());
    let native = window.gtk_window().unwrap();
    assert!(!native.accepts_focus() && native.skips_taskbar_hint());
    let pointer_enter = || {
        native.emit_by_name::<bool>(
            "enter-notify-event",
            &[&gdk::Event::new(gdk::EventType::EnterNotify)],
        );
    };
    pointer_enter();
    assert!(!handle
        .state::<AppState>()
        .overlay_hover_requested
        .load(std::sync::atomic::Ordering::SeqCst));
    handle
        .emit(events::EVENT_PIPELINE_ERROR, "invalid fixture event")
        .unwrap();

    let widget = VIEW.with_borrow(|view| view.as_ref().unwrap().primary.clone());
    let pipeline = handle.state::<SharedPipeline>();
    store.set("overlay_show_detailed_loading", serde_json::json!(true));
    for (phase, message) in [
        (PipelineState::Transcribing, "Transcribing…"),
        (PipelineState::Routing, "Choosing a preset…"),
        (PipelineState::Rewriting, "Rewriting…"),
    ] {
        crate::pipeline::tests::publish_native_overlay_test_phase(&pipeline, phase);
        pump(
            app,
            "busy phase shows a working indicator without a webview",
            || {
                native.is_mapped()
                    && check_view(|view| {
                        view.spinner.is_visible() && view.status.text().as_str() == message
                    })
            },
        );
        pointer_enter();
        assert!(!handle
            .state::<AppState>()
            .overlay_hover_requested
            .load(std::sync::atomic::Ordering::SeqCst));
    }
    click_recording(
        &handle,
        PresentationPhase {
            session_epoch: u64::MAX,
            state: PipelineState::Idle,
        },
    );
    click_recording(&handle, *pipeline.presentation_sources().0.borrow());
    assert_eq!(pipeline.state(), PipelineState::Rewriting);
    store.set("widget_position", serde_json::json!("bottom-center"));
    crate::pipeline::tests::publish_native_overlay_test_phase(&pipeline, PipelineState::Idle);
    pump(app, "idle hides a completed processing indicator", || {
        !native.is_mapped()
    });
    widget.clicked();
    pump(
        app,
        "recording maps the indicator and starts local drawing",
        || native.is_mapped() && check_view(|view| view.wave_tick.is_some()),
    );
    pump(app, "manual OCR without a provider stays disabled", || {
        check_view(|view| view.ocr.is_visible() && !view.ocr.is_sensitive())
    });
    let wave = VIEW.with_borrow(|view| view.as_ref().unwrap().wave.clone());
    let paints = std::rc::Rc::new(std::cell::Cell::new(0));
    let observed = paints.clone();
    wave.connect_draw(move |widget, _| {
        if widget.allocated_width() > 1 {
            observed.set(observed.get() + 1);
        }
        gtk::glib::Propagation::Proceed
    });
    wave.queue_draw();
    pump(app, "the mapped waveform paints native frames", || {
        paints.get() >= 2
    });
    assert!(widget.style_context().has_class("recording"));
    let allocation = native.allocation();
    let surface = gtk::cairo::ImageSurface::create(
        gtk::cairo::Format::ARgb32,
        allocation.width(),
        allocation.height(),
    )
    .unwrap();
    let context = gtk::cairo::Context::new(&surface).unwrap();
    native.draw(&context);
    let screenshot =
        gdk::pixbuf_get_from_surface(&surface, 0, 0, allocation.width(), allocation.height())
            .unwrap();
    assert!(
        screenshot.has_alpha(),
        "native pill should have transparent corners"
    );
    let pixels = screenshot.read_pixel_bytes();
    let pixel = |x: i32, y: i32| pixels.as_ref()[(y * screenshot.rowstride() + x * 4 + 3) as usize];
    assert_eq!(
        pixel(0, 0),
        0,
        "the window must not paint a background behind the pill"
    );
    assert!(
        pixel(allocation.width() / 2, allocation.height() / 2) > 240,
        "the pill body is opaque"
    );
    if let Some(directory) = std::env::var_os("KOLBOO_NATIVE_WINDOW_DIRECTORY") {
        screenshot
            .savev(
                std::path::PathBuf::from(directory).join("native-recording-pill.png"),
                "png",
                &[],
            )
            .unwrap();
    }

    // A provider advertised in the store can be presented as available while
    // the isolated engine deliberately has no endpoint configured.
    store.set("ocr_base_url", serde_json::json!("http://127.0.0.1:9"));
    store.set("ocr_auth_mode", serde_json::json!("none"));
    let ocr_button = VIEW.with_borrow(|view| view.as_ref().unwrap().ocr.clone());
    ocr_button.clicked();
    pump(app, "manual OCR refreshes the current widget", || {
        ocr_button.is_sensitive()
    });
    let mut snapshot = tauri::async_runtime::block_on(
        crate::commands::ocr::pipeline_get_overlay_state(handle.clone(), pipeline.clone()),
    )
    .unwrap();
    snapshot.ocr_status = "running".into();
    render_ocr(&ocr_button, &snapshot);
    assert_eq!(ocr_button.label().as_deref(), Some("OCR…"));
    assert!(!ocr_button.is_sensitive());
    let stale = PresentationPhase {
        session_epoch: u64::MAX,
        state: PipelineState::Recording,
    };
    tauri::async_runtime::block_on(query_ocr(&handle, stale, true)).unwrap();
    tauri::async_runtime::block_on(query_ocr(&handle, stale, false)).unwrap();
    store.delete("ocr_base_url");
    for (signal, event) in [
        ("enter-notify-event", gdk::EventType::EnterNotify),
        ("leave-notify-event", gdk::EventType::LeaveNotify),
    ] {
        native.emit_by_name::<bool>(signal, &[&gdk::Event::new(event)]);
    }
    let session_epoch = pipeline.session_epoch().unwrap();
    for (owner, text) in [
        (session_epoch.wrapping_sub(1), "Stale"),
        (session_epoch, "שלום <test>"),
    ] {
        handle
            .emit(
                events::EVENT_STT_PARTIAL_TRANSCRIPT,
                SttPartialTranscriptPayload::Partial {
                    session_epoch: owner,
                    text: text.into(),
                },
            )
            .unwrap();
    }
    pump(app, "matching preview renders as plain text", || {
        check_view(|view| view.status.text().as_str() == "שלום <test>" && view.wave_tick.is_none())
    });
    tauri::async_runtime::block_on(crate::commands::overlay::show_overlay(handle.clone())).unwrap();
    tauri::async_runtime::block_on(crate::commands::overlay::hide_overlay(handle.clone())).unwrap();
    assert!(native.is_mapped(), "a stale hide cannot hide a recording");

    let request = handle
        .state::<crate::request_log::RequestLogStore>()
        .with_current(|log| log.id.clone())
        .unwrap();
    widget.clicked();
    let history = handle.state::<crate::history::HistoryStorage>();
    pump(app, "output is finalized and the overlay hides", || {
        !native.is_mapped()
            && history.get_by_id(&request).unwrap().is_some_and(|entry| {
                entry.status == crate::history::HistoryStatus::Success
                    && entry.text == "GTK overlay test"
            })
    });
    assert!(check_view(
        |view| view.notices.preview.is_none() && view.wave_tick.is_none()
    ));

    crate::recording_completion::emit_pipeline_error(
        &handle,
        "Synthetic microphone failure",
        Some(&request),
    );
    pump(app, "error displays with retry available", || {
        native.is_mapped()
            && check_view(|view| view.retry.is_visible() && view.dismiss.is_visible())
    });
    let retry = VIEW.with_borrow(|view| view.as_ref().unwrap().retry.clone());
    retry.clicked();
    pump(
        app,
        "retry creates a new result and closes the widget",
        || {
            !native.is_mapped()
                && !pipeline.is_recovering()
                && history.get_all(Some(5)).unwrap().iter().any(|entry| {
                    entry.id != request
                        && entry.status == crate::history::HistoryStatus::Success
                        && entry.text == "GTK overlay test"
                })
        },
    );
    let completed = || {
        history
            .get_all(Some(50))
            .unwrap()
            .iter()
            .filter(|entry| {
                entry.status == crate::history::HistoryStatus::Success
                    && entry.text == "GTK overlay test"
            })
            .count()
    };
    let before = completed();
    crate::shortcuts::spawn_retry_last_recording_and_output(
        &handle,
        "Native retry shortcut fixture",
    );
    pump(
        app,
        "the existing retry shortcut still selects the latest recording",
        || completed() > before,
    );
    crate::recording_completion::emit_pipeline_error(
        &handle,
        "Synthetic microphone failure",
        Some(&request),
    );
    pump(app, "dismissable failure reappears", || native.is_mapped());
    handle
        .emit(
            events::EVENT_PIPELINE_TRANSCRIPT_READY,
            "late synthetic completion",
        )
        .unwrap();
    let dismiss = VIEW.with_borrow(|view| view.as_ref().unwrap().dismiss.clone());
    dismiss.clicked();
    pump(app, "dismiss recovers the engine and hides", || {
        !native.is_mapped()
    });

    store.set("overlay_mode", serde_json::json!("always"));
    handle.emit(events::EVENT_SETTINGS_CHANGED, ()).unwrap();
    pump(app, "Always mode shows compact widget", || {
        native.is_mapped()
    });
    let mode = |next: &str| {
        tauri::async_runtime::block_on(crate::commands::overlay::set_overlay_mode(
            handle.clone(),
            next.into(),
        ))
    };
    assert!(mode("invalid").is_err());
    store.set("overlay_mode", serde_json::json!("never"));
    mode("never").unwrap();
    pump(app, "Never mode hides", || !native.is_mapped());
    crate::recording_completion::emit_pipeline_error(&handle, "Synthetic failure", None);
    pump(
        app,
        "Never mode retains the error without showing it",
        || !native.is_mapped() && check_view(|view| view.notices.failure.is_some()),
    );
    store.set("overlay_mode", serde_json::json!("recording_only"));
    mode("recording_only").unwrap();
    pump(app, "error with no request exposes dismissal only", || {
        native.is_mapped()
            && check_view(|view| view.dismiss.is_visible() && !view.retry.is_visible())
    });
    dismiss.clicked();
    pump(app, "GTK overlay goes back to idle", || !native.is_mapped());

    pipeline
        .start_recording_with_output(true, None, false)
        .unwrap();
    pump(app, "a history-only capture also shows the widget", || {
        native.is_mapped()
    });
    let (error_tx, error_rx) = std::sync::mpsc::channel();
    let listener = handle.listen(events::EVENT_PIPELINE_ERROR, move |event| {
        let _ = error_tx.send(event.payload().to_owned());
    });
    widget.clicked();
    let mut failure = None;
    // The history-only stop must not fall through to normal dictation/paste
    // even when its local recovery target is unavailable.
    let deadline = Instant::now() + Duration::from_secs(8);
    while failure.is_none() {
        assert!(
            Instant::now() < deadline,
            "history-only stop did not report its failure"
        );
        failure = error_rx.try_recv().ok();
        app.run_iteration(|_, _| {});
    }
    assert!(failure.unwrap().contains("Recovery audio is unavailable"));
    handle.unlisten(listener);
    assert_eq!(pipeline.state(), PipelineState::Recording);
    pipeline.force_reset();
    pump(
        app,
        "ending the history-only fixture hides the widget",
        || !native.is_mapped(),
    );
    VIEW.take();
    window.destroy().unwrap();
}
