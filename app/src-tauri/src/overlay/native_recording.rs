//! Linux recording widget. GTK owns the surface; the pipeline owns recording,
//! output and phase. No browser, IPC polling, or idle animation is required.

use gtk::prelude::*;
use std::cell::RefCell;
use tauri::{App, AppHandle, Listener, Manager};
use tokio::sync::watch;

use super::layout::WidgetLayout;
use crate::{
    event_payloads::{PipelineErrorPayload, SttPartialTranscriptPayload},
    events, get_setting_from_store,
    pipeline::{PipelineState, PresentationPhase, SharedPipeline},
    state::AppState,
};

thread_local! {
    static VIEW: RefCell<Option<View>> = const { RefCell::new(None) };
}

pub(crate) fn installed(app: &AppHandle) -> bool {
    app.get_window("overlay").is_some() && app.get_webview_window("overlay").is_none()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Always,
    RecordingOnly,
    Never,
}

impl Mode {
    fn parse(mode: &str) -> Option<Self> {
        match mode {
            "always" => Some(Self::Always),
            "recording_only" => Some(Self::RecordingOnly),
            "never" => Some(Self::Never),
            _ => None,
        }
    }

    fn visible(self, state: PipelineState) -> bool {
        self == Self::Always || (self == Self::RecordingOnly && state != PipelineState::Idle)
    }
}

#[derive(Default)]
struct Notices {
    preview: Option<(u64, String)>,
    failure: Option<(u64, PipelineErrorPayload)>,
}

impl Notices {
    fn sync(&mut self, phase: PresentationPhase) {
        self.preview = self
            .preview
            .take()
            .filter(|(owner, _)| *owner == phase.session_epoch && allows_preview(phase.state));
        self.failure = self.failure.take().filter(|(owner, _)| {
            *owner == phase.session_epoch && phase.state.can_start_recording()
        });
    }
}

fn allows_preview(state: PipelineState) -> bool {
    matches!(
        state,
        PipelineState::Recording | PipelineState::Transcribing
    )
}

fn phase_label(state: PipelineState) -> &'static str {
    match state {
        PipelineState::Idle => "Start recording",
        PipelineState::Recording => "Recording",
        PipelineState::Transcribing => "Transcribing…",
        PipelineState::Routing => "Choosing a preset…",
        PipelineState::Rewriting => "Rewriting…",
        PipelineState::Error => "Recording failed",
    }
}

struct View {
    window: tauri::Window,
    phase: watch::Receiver<PresentationPhase>,
    notices: Notices,
    primary: gtk::Button,
    status: gtk::Label,
    wave: gtk::DrawingArea,
    wave_tick: Option<gtk::TickCallbackId>,
    spinner: gtk::Spinner,
    retry: gtk::Button,
    dismiss: gtk::Button,
    ocr: gtk::Button,
    rendered_phase: Option<PresentationPhase>,
}

impl View {
    fn render(&mut self, mode: Mode, detailed: bool) -> (WidgetLayout, bool) {
        let phase = *self.phase.borrow();
        self.notices.sync(phase);
        let failure = self.notices.failure.as_ref().map(|(_, failure)| failure);
        let state = if failure.is_some() {
            PipelineState::Error
        } else {
            phase.state
        };
        let visible = mode.visible(state);
        let recording = visible && state == PipelineState::Recording;
        let busy = visible && !state.can_start_recording() && state != PipelineState::Recording;
        let preview = self.notices.preview.as_ref().map(|(_, text)| text.as_str());
        let text = failure.map(|failure| failure.message.as_str()).or(preview);
        let expanded = state != PipelineState::Idle;

        self.primary.set_label(if recording { "■" } else { "●" });
        self.primary.set_visible(!busy);
        if recording {
            self.primary.style_context().add_class("recording");
        } else {
            self.primary.style_context().remove_class("recording");
        }
        self.primary.set_tooltip_text(Some(if recording {
            "Stop and transcribe"
        } else {
            "Start recording"
        }));
        self.status
            .set_text(text.unwrap_or_else(|| phase_label(state)));
        self.status.set_tooltip_text(text);
        self.status
            .set_visible(expanded && (text.is_some() || (!recording && (!busy || detailed))));
        self.wave.set_visible(recording && preview.is_none());
        self.spinner.set_hexpand(busy && !self.status.is_visible());
        self.spinner.set_visible(busy);
        if busy {
            self.spinner.start();
        } else {
            self.spinner.stop();
        }
        self.retry
            .set_visible(visible && failure.is_some_and(|failure| failure.request_id.is_some()));
        self.dismiss
            .set_visible(visible && state == PipelineState::Error);

        if recording && preview.is_none() {
            if self.wave_tick.is_none() {
                self.wave_tick = Some(self.wave.add_tick_callback(|wave, _| {
                    wave.queue_draw();
                    gtk::glib::ControlFlow::Continue
                }));
            }
        } else if let Some(tick) = self.wave_tick.take() {
            tick.remove();
        }

        (WidgetLayout::from_expanded(expanded), visible)
    }
}

fn with_view(operation: impl FnOnce(&mut View)) {
    VIEW.with_borrow_mut(|view| {
        if let Some(view) = view {
            operation(view);
        }
    });
}

pub(crate) fn refresh(app: &AppHandle) -> tauri::Result<()> {
    let handle = app.clone();
    app.run_on_main_thread(move || refresh_ui(&handle, false))
}

pub(crate) fn set_mode(app: &AppHandle, mode: &str) -> crate::commands::CommandResult<()> {
    let mode = Mode::parse(mode).ok_or("Invalid overlay mode")?;
    let handle = app.clone();
    app.run_on_main_thread(move || redraw(&handle, mode, true))
        .map_err(crate::commands::overlay::window_command_error)
}

fn refresh_ui(app: &AppHandle, reflow: bool) {
    let mode: String = get_setting_from_store(app, "overlay_mode", "recording_only".into());
    redraw(
        app,
        Mode::parse(&mode).unwrap_or(Mode::RecordingOnly),
        reflow,
    );
}

fn redraw(app: &AppHandle, mode: Mode, reflow: bool) {
    let detailed = get_setting_from_store(app, "overlay_show_detailed_loading", false);
    with_view(|view| {
        let (layout, visible) = view.render(mode, detailed);
        let phase = *view.phase.borrow();
        if view.rendered_phase != Some(phase) {
            view.rendered_phase = Some(phase);
            view.ocr.hide();
            if !matches!(phase.state, PipelineState::Idle | PipelineState::Recording) {
                crate::commands::overlay::schedule_hover_hide(app, 0);
            }
            if visible && phase.state == PipelineState::Recording {
                query_ocr(app, phase, false);
            }
        }
        let already_visible = view.window.is_visible().ok() == Some(true);
        if visible {
            if !already_visible
                || reflow
                || app
                    .state::<AppState>()
                    .overlay_expanded
                    .load(std::sync::atomic::Ordering::SeqCst)
                    != (layout == WidgetLayout::Expanded)
            {
                if let Err(error) = crate::commands::overlay::apply_overlay_layout(app, layout) {
                    log::warn!(
                        "Could not position native recording overlay: {}",
                        error.message
                    );
                }
            }
            if !already_visible {
                let _ = view.window.show();
            }
        } else if already_visible {
            let _ = view.window.hide();
        }
    });
}

pub(crate) fn create(app: &App) -> Result<(), Box<dyn std::error::Error>> {
    use gtk::prelude::Cast;
    *app.state::<AppState>()
        .overlay_linux_desktop_scale
        .lock()
        .map_err(|_| "Overlay desktop scale lock poisoned")? =
        crate::platform_capabilities::current_linux_desktop_scale();
    let window = tauri::window::WindowBuilder::new(app, "overlay")
        .title("Kolboo Overlay")
        .inner_size(48.0, 48.0)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .focusable(false)
        .visible_on_all_workspaces(true)
        .visible(false)
        .build()?;
    let gtk_window = window.gtk_window()?;
    gtk_window.set_skip_taskbar_hint(true);
    gtk_window.set_skip_pager_hint(true);
    super::configure_gtk_overlay_stacking(
        gtk_window.upcast_ref(),
        super::OverlayWindowPreset::Overlay,
    );
    super::native_hover::follow_parent_visibility(app.handle(), &gtk_window);

    let (phase, level, waveform) = app.state::<SharedPipeline>().presentation_sources();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.set_border_width(6);
    let css = gtk::CssProvider::new();
    css.load_from_data(include_bytes!("native_recording/recording.css"))?;

    let primary = gtk::Button::with_label("●");
    let status = gtk::Label::new(None);
    status.set_xalign(0.0);
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status.set_max_width_chars(1);
    let wave = gtk::DrawingArea::new();
    wave.set_size_request(30, 28);
    wave.connect_draw(move |widget, cr| {
        let snapshot = waveform.snapshot();
        let level = level.snapshot();
        let width = f64::from(widget.allocated_width());
        let height = f64::from(widget.allocated_height());
        cr.set_source_rgb(0.40, 0.70, 1.0);
        cr.set_line_width(2.8);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        for (x, span) in waveform_bars(
            width,
            height,
            &snapshot.mins,
            &snapshot.maxes,
            level.rms,
            level.peak,
        ) {
            cr.move_to(x, span.0);
            cr.line_to(x, span.1);
        }
        let _ = cr.stroke();
        gtk::glib::Propagation::Proceed
    });
    let spinner = gtk::Spinner::new();
    spinner.set_halign(gtk::Align::Center);
    spinner.set_valign(gtk::Align::Center);
    let retry = gtk::Button::with_label("Retry");
    let dismiss = gtk::Button::with_label("×");
    dismiss.set_tooltip_text(Some("Dismiss recording error"));
    let ocr = gtk::Button::with_label("OCR");

    gtk_window.set_widget_name("kolboo-recording-window");
    row.set_widget_name("kolboo-recording-pill");
    primary.set_widget_name("kolboo-recording-primary");
    status.set_widget_name("kolboo-recording-status");
    spinner.set_widget_name("kolboo-recording-spinner");
    for button in [&retry, &dismiss, &ocr] {
        button.style_context().add_class("kolboo-recording-action");
    }
    for widget in [
        gtk_window.upcast_ref::<gtk::Widget>(),
        row.upcast_ref(),
        primary.upcast_ref(),
        status.upcast_ref(),
        spinner.upcast_ref(),
        retry.upcast_ref(),
        dismiss.upcast_ref(),
        ocr.upcast_ref(),
    ] {
        widget
            .style_context()
            .add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    row.pack_start(&primary, false, false, 0);
    row.pack_start(&spinner, false, false, 0);
    row.pack_start(&status, true, true, 0);
    row.pack_start(&wave, true, true, 0);
    row.pack_end(&dismiss, false, false, 0);
    row.pack_end(&retry, false, false, 0);
    row.pack_end(&ocr, false, false, 0);
    window.default_vbox()?.pack_start(&row, true, true, 0);
    row.show_all();
    // Tao maps its GTK window with show_all(). Conditional controls belong to
    // the renderer, not that recursive map operation.
    for widget in [
        status.upcast_ref::<gtk::Widget>(),
        primary.upcast_ref(),
        wave.upcast_ref(),
        spinner.upcast_ref(),
        retry.upcast_ref(),
        dismiss.upcast_ref(),
        ocr.upcast_ref(),
    ] {
        widget.set_no_show_all(true);
    }

    wire_controls(app.handle(), &gtk_window, &primary, &retry, &dismiss, &ocr);
    VIEW.set(Some(View {
        window,
        phase: phase.clone(),
        notices: Notices::default(),
        primary,
        status,
        wave,
        wave_tick: None,
        spinner,
        retry,
        dismiss,
        ocr,
        rendered_phase: None,
    }));
    subscribe(app.handle(), phase);
    refresh_ui(app.handle(), true);
    Ok(())
}

fn waveform_bars<'a>(
    width: f64,
    height: f64,
    minima: &'a [f32],
    maxima: &'a [f32],
    rms: f32,
    peak: f32,
) -> impl Iterator<Item = (f64, (f64, f64))> + 'a {
    const BARS: usize = 25;
    const FLOOR: f64 = 0.0003;
    fn level(sample: f32) -> f64 {
        if sample.is_finite() {
            f64::from(sample.abs().min(1.0))
        } else {
            0.0
        }
    }
    let count = minima.len().min(maxima.len());
    let center = height / 2.0;
    let mut buckets = [0.0_f64; BARS];
    for (bar, bucket) in buckets.iter_mut().enumerate() {
        let start = bar * count / BARS;
        let end = ((bar + 1) * count / BARS).max(start + 1).min(count);
        for index in start..end {
            *bucket = bucket.max(level(minima[index])).max(level(maxima[index]));
        }
    }
    let rms = level(rms);
    let fallback = rms.max(level(peak) * 0.3);
    let use_buckets = buckets.iter().any(|bucket| *bucket > FLOOR.max(rms * 0.5));
    // Display-only logarithmic gain: quiet speech is legible without turning
    // silence into a fake waveform. Headroom follows the current signal level.
    let ceiling = (fallback * 4.0).max(0.009);
    (0..BARS).map(move |bar| {
        let range = if use_buckets { buckets[bar] } else { fallback };
        let fraction = ((range.max(FLOOR) / FLOOR).ln() / (ceiling / FLOOR).ln()).clamp(0.0, 1.0);
        let amplitude = (center - 2.0)
            .max(0.0)
            .mul_add(fraction, 0.65)
            .min((center - 1.5).max(0.0));
        (
            width * (bar as f64 + 0.5) / BARS as f64,
            (center - amplitude, center + amplitude),
        )
    })
}

fn wire_controls(
    app: &AppHandle,
    window: &gtk::ApplicationWindow,
    primary: &gtk::Button,
    retry: &gtk::Button,
    dismiss: &gtk::Button,
    ocr: &gtk::Button,
) {
    let handle = app.clone();
    primary.connect_clicked(move |_| {
        with_view(|view| {
            let expected = *view.phase.borrow();
            let app = handle.clone();
            tauri::async_runtime::spawn_blocking(move || click_recording(&app, expected));
        });
    });
    let handle = app.clone();
    retry.connect_clicked(move |_| {
        with_view(|view| {
            let id = view
                .notices
                .failure
                .as_ref()
                .and_then(|(_, failure)| failure.request_id.clone());
            if let Some(id) = id {
                crate::shortcuts::spawn_retry_recording_and_output(&handle, id);
            }
        });
    });
    let handle = app.clone();
    dismiss.connect_clicked(move |_| {
        let app = handle.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let _ = crate::commands::recording::pipeline_force_reset(
                app.clone(),
                app.state::<SharedPipeline>(),
            );
        });
    });
    let handle = app.clone();
    ocr.connect_clicked(move |button| {
        button.set_sensitive(false);
        with_view(|view| {
            query_ocr(&handle, *view.phase.borrow(), true);
        });
    });

    window.add_events(gdk::EventMask::ENTER_NOTIFY_MASK | gdk::EventMask::LEAVE_NOTIFY_MASK);
    let handle = app.clone();
    window.connect_enter_notify_event(move |window, event| {
        if window.is_visible() && event.detail() != gdk::NotifyType::Inferior {
            with_view(|view| {
                if matches!(
                    view.phase.borrow().state,
                    PipelineState::Idle | PipelineState::Recording
                ) {
                    let app = handle.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = crate::commands::overlay::show_overlay_hover(app).await;
                    });
                }
            });
        }
        gtk::glib::Propagation::Proceed
    });
    let handle = app.clone();
    window.connect_leave_notify_event(move |window, event| {
        if window.is_visible() && event.detail() != gdk::NotifyType::Inferior {
            crate::commands::overlay::schedule_hover_hide(&handle, 220);
        }
        gtk::glib::Propagation::Proceed
    });
}

fn click_recording(app: &AppHandle, expected: PresentationPhase) {
    let pipeline = app.state::<SharedPipeline>();
    let (phase, _, _) = pipeline.presentation_sources();
    if *phase.borrow() != expected {
        return;
    }
    let state = app.state::<AppState>();
    let sound = get_setting_from_store(app, "sound_enabled", true);
    let audio_cue: String = get_setting_from_store(app, "audio_cue", "kolboo".into());
    let cue = crate::audio::AudioCue::from_str(&audio_cue);
    let audio = app.try_state::<crate::audio_mute::AudioMuteManager>();
    let playback = crate::core::recording::get_playing_audio_handling(app);
    match expected.state {
        PipelineState::Recording if pipeline.is_history_only_recording() => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let result = crate::commands::recording::pipeline_stop_and_transcribe(
                    app.clone(),
                    app.state::<SharedPipeline>(),
                )
                .await;
                if let Err(error) = result {
                    crate::recording_completion::emit_pipeline_error(&app, &error.message, None);
                }
            });
        }
        PipelineState::Recording => {
            crate::stop_recording(
                app,
                &state,
                sound,
                cue,
                &audio,
                playback,
                "Recording overlay",
            );
        }
        phase if phase.can_start_recording() => {
            crate::core::recording::start_recording(
                app,
                &state,
                sound,
                cue,
                &audio,
                playback,
                "Recording overlay",
            );
        }
        _ => {}
    }
}

fn query_ocr(
    app: &AppHandle,
    expected: PresentationPhase,
    activate: bool,
) -> tauri::async_runtime::JoinHandle<()> {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        use crate::commands::ocr::{overlay_state, pipeline_trigger_active_window_ocr};
        let pipeline = app.state::<SharedPipeline>();
        if activate {
            let (phase, _, _) = pipeline.presentation_sources();
            if *phase.borrow() != expected {
                return;
            }
            let _ = pipeline_trigger_active_window_ocr(app.clone(), pipeline.clone()).await;
        }
        let ocr = overlay_state(&app, &pipeline).await;
        let _ = app.run_on_main_thread(move || {
            with_view(|view| {
                if *view.phase.borrow() != expected {
                    return;
                }
                render_ocr(&view.ocr, &ocr);
            });
        });
    })
}

fn render_ocr(button: &gtk::Button, ocr: &crate::commands::ocr::OverlayPipelineState) {
    button.set_visible(ocr.ocr_manual_available);
    button.set_sensitive(
        ocr.ocr_provider.available && !matches!(ocr.ocr_status.as_str(), "running" | "done"),
    );
    button.set_tooltip_text(
        ocr.ocr_provider
            .reason
            .as_deref()
            .or(Some("Capture the active window for OCR")),
    );
    button.set_label(if ocr.ocr_status == "running" {
        "OCR…"
    } else {
        "OCR"
    });
}

async fn watch_phase(app: AppHandle, mut changes: watch::Receiver<PresentationPhase>) {
    while changes.changed().await.is_ok() {
        let _ = refresh(&app);
    }
}

fn subscribe(app: &AppHandle, phase: watch::Receiver<PresentationPhase>) {
    tauri::async_runtime::spawn(watch_phase(app.clone(), phase.clone()));

    let handle = app.clone();
    app.listen(events::EVENT_SETTINGS_CHANGED, move |_| {
        let handle = handle.clone();
        let _ = handle
            .clone()
            .run_on_main_thread(move || refresh_ui(&handle, true));
    });

    let handle = app.clone();
    let error_phase = phase.clone();
    app.listen(events::EVENT_PIPELINE_ERROR, move |event| {
        let Ok(failure) = serde_json::from_str::<PipelineErrorPayload>(event.payload()) else {
            return;
        };
        let epoch = error_phase.borrow().session_epoch;
        dispatch_notice(&handle, epoch, move |notices| {
            notices.preview = None;
            notices.failure = Some((epoch, failure));
        });
    });

    let handle = app.clone();
    app.listen(events::EVENT_STT_PARTIAL_TRANSCRIPT, move |event| {
        if let Ok(SttPartialTranscriptPayload::Partial {
            session_epoch,
            text,
        }) = serde_json::from_str(event.payload())
        {
            dispatch_notice(&handle, session_epoch, move |notices| {
                notices.preview = Some((session_epoch, text));
            });
        }
    });
    // The phase watch already clears notices when their recording ends.
    // Unscoped completion events can arrive after a newer error and must not
    // clear whatever the current recording is displaying.
}

fn dispatch_notice(
    app: &AppHandle,
    epoch: u64,
    update: impl FnOnce(&mut Notices) + Send + 'static,
) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        with_view(|view| {
            if view.phase.borrow().session_epoch == epoch {
                update(&mut view.notices);
            }
        });
        refresh_ui(&handle, false);
    });
}

#[cfg(test)]
pub(crate) mod tests;
