//! A lazy GTK answer surface. The request and replay state stays in the
//! Quick Ask session registry; widgets never own a provider task.

use gtk::prelude::*;
use std::{cell::RefCell, sync::atomic::Ordering};
use tauri::{AppHandle, Listener, Manager};

use crate::{
    event_payloads::{QuickAskAnswerPayload, QuickAskStatePayload},
    get_setting_from_store,
    pipeline::{resolve_profile_for_foreground_app, SharedPipeline},
    sessions::quick_ask::{cancel_quick_ask, presentation_window, QUICK_ASK_WINDOW_LABEL},
    settings::RewriteProgramPromptProfile,
    state::AppState,
};

thread_local! {
    static VIEW: RefCell<Option<View>> = const { RefCell::new(None) };
}

struct View {
    window: gtk::ApplicationWindow,
    question: gtk::Label,
    status: gtk::Label,
    answer: gtk::TextBuffer,
    copy: gtk::Button,
    revision: Option<u64>,
    request: Option<String>,
    content: String,
    auto_dismiss: bool,
}

impl View {
    fn render(&mut self, snapshot: &QuickAskStatePayload) {
        if self
            .revision
            .is_some_and(|revision| revision >= snapshot.revision)
        {
            return;
        }
        self.revision = Some(snapshot.revision);
        let question = snapshot.started.as_ref();
        let request = question.and_then(|started| started.request_id.as_deref());
        if request != self.request.as_deref() {
            self.answer.set_text("");
            self.content.clear();
            self.request = request.map(str::to_owned);
        }
        self.question.set_text(
            question
                .and_then(|value| value.question.as_deref())
                .unwrap_or(""),
        );
        let partial = snapshot
            .partial
            .as_ref()
            .map(|value| value.text.as_str())
            .unwrap_or("");
        let (status, content) = match snapshot.answer.as_ref() {
            Some(QuickAskAnswerPayload::Ok(answer)) => ("Answer", answer.answer.as_str()),
            Some(QuickAskAnswerPayload::Err(failure)) => (failure.error.as_str(), partial),
            None if question.is_none() => ("", ""),
            None if partial.is_empty() => ("Thinking…", partial),
            None => ("Answering…", partial),
        };
        self.status.set_text(status);
        if let Some(suffix) = content.strip_prefix(&self.content) {
            if !suffix.is_empty() {
                self.answer.insert(&mut self.answer.end_iter(), suffix);
            }
        } else {
            self.answer.set_text(content);
        }
        self.content.clear();
        self.content.push_str(content);
        self.copy.set_sensitive(!content.is_empty());
    }
}

pub(crate) fn render(snapshot: &QuickAskStatePayload) {
    VIEW.with_borrow_mut(|view| {
        if let Some(view) = view {
            view.render(snapshot);
        }
    });
}

fn should_auto_dismiss(app: &AppHandle) -> bool {
    let profile = app
        .try_state::<SharedPipeline>()
        .and_then(|pipeline| resolve_profile_for_foreground_app(&pipeline.config()).0);
    let profiles: Vec<RewriteProgramPromptProfile> =
        get_setting_from_store(app, "rewrite_program_prompt_profiles", Vec::new());
    let default_mode: String =
        get_setting_from_store(app, "quick_ask_dismiss_mode", "manual".into());
    effective_auto_dismiss(&profiles, profile.as_deref(), &default_mode)
}

fn effective_auto_dismiss(
    profiles: &[RewriteProgramPromptProfile],
    profile: Option<&str>,
    global: &str,
) -> bool {
    let mode = |id: &str| {
        profiles
            .iter()
            .find(|profile| profile.id == id)
            .and_then(|profile| profile.quick_ask_dismiss_mode.as_deref())
    };
    profile
        .and_then(mode)
        .or_else(|| mode("default"))
        .unwrap_or(global)
        == "auto"
}

pub(super) fn ensure_window(
    app: &AppHandle,
) -> Result<tauri::Window, Box<dyn std::error::Error + Send + Sync>> {
    let state = app.state::<AppState>();
    if state.quick_ask_window_creating.swap(true, Ordering::SeqCst) {
        return Err("Quick Ask window creation already in progress".into());
    }
    let result = build_or_reuse(app);
    state
        .quick_ask_window_creating
        .store(false, Ordering::SeqCst);
    result
}

fn build_or_reuse(
    app: &AppHandle,
) -> Result<tauri::Window, Box<dyn std::error::Error + Send + Sync>> {
    let auto_dismiss = should_auto_dismiss(app);
    if let Some(window) = presentation_window(app) {
        app.run_on_main_thread(move || {
            VIEW.with_borrow_mut(|view| {
                if let Some(view) = view {
                    view.auto_dismiss = auto_dismiss;
                }
            });
        })?;
        return Ok(window);
    }
    let preset = super::OverlayWindowPreset::QuickAsk;
    let (width, height) = preset.size();
    let window = tauri::window::WindowBuilder::new(app, QUICK_ASK_WINDOW_LABEL)
        .title(preset.title())
        .inner_size(width, height)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .focused(false)
        .visible(false)
        .build()?;
    #[cfg(test)]
    super::tests::quick_ask_configuration_barrier(preset);
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    let native = window.clone();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let _ = send.send(attach_view_or_destroy(&handle, &native, auto_dismiss));
    })?;
    receive.recv()??;
    Ok(window)
}

fn attach_view_or_destroy(
    app: &AppHandle,
    window: &tauri::Window,
    auto_dismiss: bool,
) -> tauri::Result<()> {
    let result = attach_view(app, window, auto_dismiss);
    if result.is_err() {
        let _ = window.destroy();
    }
    result
}

fn attach_view(app: &AppHandle, window: &tauri::Window, auto_dismiss: bool) -> tauri::Result<()> {
    let gtk_window = window.gtk_window()?;
    gtk_window.set_skip_taskbar_hint(true);
    gtk_window.set_skip_pager_hint(true);
    super::configure_gtk_overlay_stacking(
        gtk_window.upcast_ref(),
        super::OverlayWindowPreset::QuickAsk,
    );

    let panel = gtk::Box::new(gtk::Orientation::Vertical, 8);
    panel.set_border_width(12);
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let question = gtk::Label::new(None);
    question.set_xalign(0.0);
    question.set_ellipsize(gtk::pango::EllipsizeMode::End);
    question.set_selectable(true);
    let copy = gtk::Button::with_label("Copy answer");
    copy.set_sensitive(false);
    let close = gtk::Button::with_label("Close");
    header.pack_start(&question, true, true, 0);
    header.pack_end(&close, false, false, 0);
    header.pack_end(&copy, false, false, 0);
    panel.pack_start(&header, false, false, 0);

    let status = gtk::Label::new(None);
    status.set_xalign(0.0);
    status.set_line_wrap(true);
    status.set_max_width_chars(55);
    status.set_lines(3);
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status.set_selectable(true);
    panel.pack_start(&status, false, false, 0);

    let answer = gtk::TextBuffer::new(gtk::TextTagTable::NONE);
    let text = gtk::TextView::with_buffer(&answer);
    // Treat generated text as data, never as Pango markup, HTML, or a link.
    text.set_editable(false);
    text.set_wrap_mode(gtk::WrapMode::WordChar);
    text.set_left_margin(7);
    text.set_right_margin(7);
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.add(&text);
    panel.pack_start(&scroll, true, true, 0);
    window.default_vbox()?.pack_start(&panel, true, true, 0);
    panel.show_all();

    connect_controls(app, &gtk_window, &close, &copy);
    let handle = app.clone();
    let owner = window.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            // The window manager's close request has already been routed by
            // Tao. Keep teardown owned by the same request as the Close button.
            api.prevent_close();
            let app = handle.clone();
            let owner = owner.clone();
            let _ = handle.run_on_main_thread(move || {
                if let Ok(window) = owner.gtk_window() {
                    dismiss_displayed(&app, &window, false);
                }
            });
        }
    });
    VIEW.set(Some(View {
        window: gtk_window,
        question,
        status,
        answer,
        copy,
        revision: None,
        request: None,
        content: String::new(),
        auto_dismiss,
    }));
    Ok(())
}

fn connect_controls(
    app: &AppHandle,
    window: &gtk::ApplicationWindow,
    close: &gtk::Button,
    copy: &gtk::Button,
) {
    let handle = app.clone();
    let owner = window.downgrade();
    close.connect_clicked(move |_| {
        if let Some(owner) = owner.upgrade() {
            dismiss_displayed(&handle, &owner, false);
        }
    });
    copy.connect_clicked(|button| {
        VIEW.with_borrow(|view| {
            if let Some(view) = view
                .as_ref()
                .filter(|view| &view.copy == button && !view.content.is_empty())
            {
                gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&view.content);
            }
        });
    });
    let handle = app.clone();
    window.connect_key_press_event(move |window, event| {
        if event.keyval() == gdk::keys::constants::Escape {
            dismiss_displayed(&handle, window, false);
            return gtk::glib::Propagation::Stop;
        }
        gtk::glib::Propagation::Proceed
    });
    let handle = app.clone();
    window.connect_focus_out_event(move |window, _| {
        dismiss_displayed(&handle, window, true);
        gtk::glib::Propagation::Proceed
    });
    let handle = app.clone();
    let transcription = app.listen(
        crate::events::EVENT_PIPELINE_TRANSCRIPTION_STARTED,
        move |_| {
            crate::sessions::quick_ask::recording_started(&handle);
        },
    );
    let handle = app.clone();
    window.connect_destroy(move |window| {
        handle.unlisten(transcription);
        VIEW.with_borrow_mut(|view| {
            if view.as_ref().is_some_and(|view| &view.window == window) {
                *view = None;
            }
        });
    });
}

fn dismiss_displayed(app: &AppHandle, source: &gtk::ApplicationWindow, auto_only: bool) {
    let request = VIEW.with_borrow(|view| {
        view.as_ref()
            .filter(|view| &view.window == source && (!auto_only || view.auto_dismiss))
            .and_then(|view| view.request.clone())
    });
    if let Some(request) = request {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            cancel_quick_ask(app, request, Some(true));
        });
    }
}

#[cfg(test)]
pub(crate) mod tests;
