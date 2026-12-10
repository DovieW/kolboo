//! GTK preset picker. Only the visibility controller knows about the recording
//! window; the picker itself owns no webview, IPC connection, or polling task.

use gtk::prelude::*;
use std::{cell::RefCell, sync::atomic::Ordering};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize};

use super::layout::PhysicalRect;
use crate::{
    llm::LlmConfig,
    pipeline::SharedPipeline,
    settings::{IntentRouterStrategy, RewriteProgramPromptProfile},
    state::AppState,
};

thread_local! {
    static WINDOW: RefCell<Option<gtk::Window>> = const { RefCell::new(None) };
}

pub(crate) struct PresetMenu {
    profile_id: String,
    choices: Vec<Choice>,
}

#[derive(Debug, PartialEq, Eq)]
struct Choice {
    id: String,
    name: String,
    description: Option<String>,
}

impl PresetMenu {
    pub(crate) fn for_profile(config: &LlmConfig, profile_id: &str) -> Option<Self> {
        let profile = config
            .program_prompt_profiles
            .iter()
            .find(|profile| profile.id == profile_id)?;
        let rewrite_enabled = if profile_id == "default" {
            config.enabled
        } else {
            profile.rewrite_llm_enabled.unwrap_or(config.enabled)
        };
        if !rewrite_enabled
            || profile.presets.is_empty()
            || !profile.router.as_ref().is_some_and(|router| {
                router.enabled && router.strategy != IntentRouterStrategy::Off
            })
        {
            return None;
        }
        Some(Self {
            profile_id: profile_id.to_owned(),
            choices: profile
                .presets
                .iter()
                .map(|preset| Choice {
                    id: preset.id.clone(),
                    name: preset.name.trim().to_owned(),
                    description: None,
                })
                .collect(),
        })
    }

    pub(crate) fn add_descriptions(&mut self, profiles: &[RewriteProgramPromptProfile]) {
        // Display metadata is intentionally not part of the engine's runtime
        // preset contract. Enrich existing choices; never add IDs from the store.
        if let Some(profile) = profiles
            .iter()
            .find(|profile| profile.id == self.profile_id)
        {
            for choice in &mut self.choices {
                choice.description = profile
                    .presets
                    .iter()
                    .find(|preset| preset.id == choice.id)
                    .and_then(|preset| preset.description.clone());
            }
        }
    }
}

pub(super) fn follow_parent_visibility(app: &AppHandle, parent: &gtk::ApplicationWindow) {
    let app = app.clone();
    parent.connect_unmap(move |_| {
        // Fallback hides can bypass the renderer, but may not leave a floating
        // picker behind. Invalidate in-progress shows too, even before their
        // foreground lookup has finished and a picker has been requested.
        crate::commands::overlay::schedule_hover_hide(&app, 0);
    });
}

/// Must run on the GTK thread. Visibility operations are posted in order by
/// the worker-side lifecycle controller.
pub(crate) fn show(app: AppHandle, menu: PresetMenu, rect: PhysicalRect, scale: f64) {
    let pipeline = app.state::<SharedPipeline>().inner().clone();
    let active = pipeline
        .peek_session_preset_lock()
        .filter(|(owner, _)| owner.as_deref() == Some(&menu.profile_id))
        .map(|(_, id)| id);

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title("Kolboo Presets");
    window.set_decorated(false);
    window.set_skip_taskbar_hint(true);
    window.set_skip_pager_hint(true);
    window.stick();
    super::configure_gtk_overlay_stacking(&window, super::OverlayWindowPreset::Hover);

    let position = PhysicalPosition::new(rect.x, rect.y).to_logical::<i32>(scale);
    let size = PhysicalSize::new(rect.width, rect.height).to_logical::<i32>(scale);
    window.move_(position.x, position.y);
    window.set_default_size(size.width, size.height);

    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    let choices = gtk::Box::new(gtk::Orientation::Vertical, 4);
    choices.set_border_width(8);
    scroll.add(&choices);
    window.add(&scroll);

    let auto = gtk::RadioButton::with_label("Auto");
    let mut buttons = vec![(auto.clone(), None)];
    for Choice {
        id,
        name,
        description,
    } in menu.choices
    {
        let label: String = name.chars().take(20).collect();
        let button = gtk::RadioButton::with_label_from_widget(
            &auto,
            if label.is_empty() { "Preset" } else { &label },
        );
        button.set_tooltip_text(description.as_deref().or(Some(&name)));
        if active.as_deref() == Some(&id) {
            button.set_active(true);
        }
        buttons.push((button, Some(id)));
    }
    // Set the initial selection before connecting handlers: opening a menu
    // must not mutate the one-shot lock, even when it belongs to another profile.
    for (button, preset_id) in buttons {
        let pipeline = pipeline.clone();
        let profile_id = menu.profile_id.clone();
        button.connect_toggled(move |button| {
            if button.is_active() {
                let _ =
                    pipeline.set_session_preset_lock(Some(profile_id.clone()), preset_id.clone());
            }
        });
        choices.add(&button);
    }

    let enter_app = app.clone();
    window.add_events(gdk::EventMask::ENTER_NOTIFY_MASK | gdk::EventMask::LEAVE_NOTIFY_MASK);
    window.connect_enter_notify_event(move |window, event| {
        if window.is_visible() && event.detail() != gdk::NotifyType::Inferior {
            enter_app
                .state::<AppState>()
                .overlay_hover_epoch
                .fetch_add(1, Ordering::SeqCst);
        }
        gtk::glib::Propagation::Proceed
    });
    window.connect_leave_notify_event(move |window, event| {
        if window.is_visible() && event.detail() != gdk::NotifyType::Inferior {
            crate::commands::overlay::schedule_hover_hide(&app, 200);
        }
        gtk::glib::Propagation::Proceed
    });
    window.show_all();
    WINDOW.set(Some(window));
}

pub(crate) fn hide() {
    if let Some(window) = WINDOW.take() {
        window.hide();
        window.close();
    }
}

#[cfg(test)]
pub(crate) fn window_for_test() -> Option<gtk::Window> {
    WINDOW.with(|window| window.borrow().clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_eligibility_uses_effective_rewrite_and_router_settings() {
        let profiles = serde_json::from_value(serde_json::json!([
            {"id": "default", "name": "Default", "rewrite_llm_enabled": false,
             "presets": [{"id": "summarize", "name": " Summary "}],
             "router": {"enabled": true, "strategy": "llm"}},
            {"id": "editor", "name": "Editor", "rewrite_llm_enabled": true,
             "presets": [{"id": "edit", "name": "Edit"}],
             "router": {"enabled": true, "strategy": "embeddings"}},
            {"id": "disabled", "name": "Disabled", "router": {"enabled": false, "strategy": "llm"},
             "presets": [{"id": "notes", "name": "Notes"}]},
            {"id": "off", "name": "Off", "router": {"enabled": true, "strategy": "off"},
             "presets": [{"id": "notes", "name": "Notes"}]},
            {"id": "unconfigured", "name": "Unconfigured",
             "presets": [{"id": "notes", "name": "Notes"}]},
            {"id": "empty", "name": "Empty", "router": {"enabled": true, "strategy": "llm"}}
        ]))
        .unwrap();
        let mut config = LlmConfig {
            enabled: true,
            ..LlmConfig::default()
        };
        config.program_prompt_profiles =
            crate::llm::profile_conversion::build_program_prompt_profiles(
                profiles,
                &config.prompts,
            );
        let mut menu = PresetMenu::for_profile(&config, "default").unwrap();
        assert_eq!(menu.choices[0].name, "Summary");
        menu.add_descriptions(&[]);
        assert_eq!(menu.choices[0].description, None);
        for id in ["missing", "disabled", "off", "unconfigured", "empty"] {
            assert!(PresetMenu::for_profile(&config, id).is_none(), "{id}");
        }
        config.enabled = false;
        assert!(PresetMenu::for_profile(&config, "default").is_none());
        assert!(PresetMenu::for_profile(&config, "editor").is_some());
    }
}
