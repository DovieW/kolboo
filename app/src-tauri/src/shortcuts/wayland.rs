//! Wayland global-shortcut registration through the XDG Desktop Portal.
//!
//! Kolboo deliberately runs its GTK windows through XWayland when available so
//! the recording overlay can use absolute screen coordinates. That does not
//! turn the surrounding desktop session into X11: a native Wayland application
//! such as Chrome will still receive a key grabbed by Kolboo's X11 connection.
//! The compositor-owned portal is therefore the only reliable place to both
//! receive and consume global shortcuts in a Wayland session.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, ListShortcutsOptions,
    NewShortcut,
};
use ashpd::desktop::{CreateSessionOptions, Session};
use ashpd::AppID;
use futures_util::StreamExt;
use tauri::AppHandle;
use tokio::sync::{Mutex, OnceCell};

use crate::settings::{HotkeyAction, HotkeyConfig, HotkeyShortcutCard};

use super::HotkeyRegistrationMode;

struct PortalShortcutSession {
    portal: GlobalShortcuts,
    session: Session<GlobalShortcuts>,
    card_ids: HashMap<String, String>,
    activated_task: tauri::async_runtime::JoinHandle<()>,
    deactivated_task: tauri::async_runtime::JoinHandle<()>,
}

pub(crate) async fn desktop_shortcut_assignments() -> Result<HashMap<String, Option<String>>, String>
{
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let current = portal_session().lock().await;
        let Some(current) = current.as_ref() else {
            return Ok(HashMap::new());
        };
        let response = current
            .portal
            .list_shortcuts(&current.session, ListShortcutsOptions::default())
            .await
            .and_then(|request| request.response())
            .map_err(|_| "The desktop could not report its shortcut assignments.".to_owned())?;
        Ok(assignment_labels(
            &current.card_ids,
            response
                .shortcuts()
                .iter()
                .map(|s| (s.id(), s.trigger_description())),
        ))
    })
    .await
    .map_err(|_| "The desktop did not respond to the shortcut check.".to_owned())?
}

pub(crate) async fn configure_desktop_shortcuts() -> bool {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let current = portal_session().lock().await;
        let Some(current) = current.as_ref() else {
            return false;
        };
        current
            .portal
            .configure_shortcuts(&current.session, None, ConfigureShortcutsOptions::default())
            .await
            .is_ok()
    })
    .await
    .unwrap_or(false)
}

fn assignment_labels<'a>(
    card_ids: &HashMap<String, String>,
    shortcuts: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> HashMap<String, Option<String>> {
    let reported: HashMap<_, _> = shortcuts.into_iter().collect();
    card_ids
        .iter()
        .map(|(portal_id, card_id)| {
            let label = reported.get(portal_id.as_str()).map(|label| label.trim());
            (
                card_id.clone(),
                label.filter(|label| !label.is_empty()).map(str::to_owned),
            )
        })
        .collect()
}

fn portal_session() -> &'static Mutex<Option<PortalShortcutSession>> {
    static SESSION: OnceLock<Mutex<Option<PortalShortcutSession>>> = OnceLock::new();
    SESSION.get_or_init(|| Mutex::new(None))
}

pub(crate) async fn unregister_hotkey_cards() -> Result<(), String> {
    let mut current = portal_session().lock().await;
    close_session(current.take()).await
}

pub(crate) async fn register_hotkey_cards(
    app: &AppHandle,
    cards: &[HotkeyShortcutCard],
    mode: HotkeyRegistrationMode,
) -> Result<(), String> {
    let registrations = collect_portal_shortcuts(cards);
    let mut current = portal_session().lock().await;

    // A portal session permits BindShortcuts exactly once. Replacing settings
    // therefore means replacing the complete session.
    close_session(current.take()).await?;

    if registrations.is_empty() {
        log::info!("No Wayland portal shortcuts are enabled");
        return Ok(());
    }

    match create_session(app, registrations).await {
        Ok(session) => {
            *current = Some(session);
            log::info!("Wayland portal shortcuts registered successfully");
            Ok(())
        }
        Err(error) if mode == HotkeyRegistrationMode::StartupBestEffort => {
            log::warn!("Wayland portal shortcut registration failed: {error}");
            Err(error)
        }
        Err(error) => Err(error),
    }
}

async fn close_session(session: Option<PortalShortcutSession>) -> Result<(), String> {
    let Some(session) = session else {
        return Ok(());
    };

    session.activated_task.abort();
    session.deactivated_task.abort();
    session
        .session
        .close()
        .await
        .map_err(|error| format!("Failed to close the Wayland shortcut session: {error}"))
}

struct PortalRegistration {
    id: String,
    card_id: String,
    action: HotkeyAction,
    shortcut: NewShortcut,
}

async fn create_session(
    app: &AppHandle,
    registrations: Vec<PortalRegistration>,
) -> Result<PortalShortcutSession, String> {
    register_portal_app(app).await?;

    let portal = GlobalShortcuts::new()
        .await
        .map_err(|error| format!("The Wayland global-shortcut portal is unavailable: {error}"))?;

    if portal.version() < 1 {
        return Err("The Wayland global-shortcut portal has an unsupported version".to_string());
    }

    let session = portal
        .create_session(CreateSessionOptions::default())
        .await
        .map_err(|error| format!("Failed to create a Wayland shortcut session: {error}"))?;

    let shortcuts: Vec<NewShortcut> = registrations
        .iter()
        .map(|registration| registration.shortcut.clone())
        .collect();
    let request = match portal
        .bind_shortcuts(&session, &shortcuts, None, BindShortcutsOptions::default())
        .await
    {
        Ok(request) => request,
        Err(error) => {
            let _ = session.close().await;
            return Err(format!(
                "Failed to request Wayland global shortcuts: {error}"
            ));
        }
    };
    let response = match request.response() {
        Ok(response) => response,
        Err(error) => {
            let _ = session.close().await;
            return Err(format!(
                "Wayland global-shortcut approval was not completed: {error}"
            ));
        }
    };

    let bound_ids = assigned_shortcut_ids(
        response
            .shortcuts()
            .iter()
            .map(|shortcut| (shortcut.id(), shortcut.trigger_description())),
    );
    let unassigned_ids = response
        .shortcuts()
        .iter()
        .filter(|shortcut| shortcut.trigger_description().trim().is_empty())
        .map(|shortcut| shortcut.id())
        .collect::<Vec<_>>();
    if !unassigned_ids.is_empty() {
        log::warn!(
            "Wayland portal returned shortcuts without assigned triggers: {}",
            unassigned_ids.join(", ")
        );
    }
    if !registrations
        .iter()
        .any(|registration| bound_ids.contains(registration.id.as_str()))
    {
        let _ = session.close().await;
        // Some portal implementations persist an explicit "unassigned" choice
        // and return the shortcut ID as approved even though no key can activate it.
        return Err(
            "No Wayland global shortcuts have assigned keys. The requested key may conflict with another desktop shortcut; free the conflicting key or assign it to Kolboo in System Settings > Keyboard > Shortcuts."
                .to_string(),
        );
    }

    for shortcut in response.shortcuts() {
        log::info!(
            "Wayland shortcut bound: id={} trigger={}",
            shortcut.id(),
            shortcut.trigger_description()
        );
    }

    let mut activated = match portal.receive_activated().await {
        Ok(stream) => stream,
        Err(error) => {
            let _ = session.close().await;
            return Err(format!(
                "Failed to listen for Wayland shortcut presses: {error}"
            ));
        }
    };
    let mut deactivated = match portal.receive_deactivated().await {
        Ok(stream) => stream,
        Err(error) => {
            let _ = session.close().await;
            return Err(format!(
                "Failed to listen for Wayland shortcut releases: {error}"
            ));
        }
    };
    // The desktop can assign a previously unbound shortcut while this session
    // is open. Only the portal decides when a registered ID is activated.
    let card_ids = registrations
        .iter()
        .map(|r| (r.id.clone(), r.card_id.clone()))
        .collect();
    let actions = Arc::new(portal_actions(registrations));

    let pressed_app = app.clone();
    let pressed_actions = Arc::clone(&actions);
    let activated_task = tauri::async_runtime::spawn(async move {
        while let Some(event) = activated.next().await {
            if let Some(action) = pressed_actions.get(event.shortcut_id()).copied() {
                super::handle_hotkey_action_event(&pressed_app, action, true);
            }
        }
    });

    let released_app = app.clone();
    let deactivated_task = tauri::async_runtime::spawn(async move {
        while let Some(event) = deactivated.next().await {
            if let Some(action) = actions.get(event.shortcut_id()).copied() {
                super::handle_hotkey_action_event(&released_app, action, false);
            }
        }
    });

    Ok(PortalShortcutSession {
        portal,
        session,
        card_ids,
        activated_task,
        deactivated_task,
    })
}

fn portal_actions(registrations: Vec<PortalRegistration>) -> HashMap<String, HotkeyAction> {
    registrations
        .into_iter()
        .map(|r| (r.id, r.action))
        .collect()
}

fn assigned_shortcut_ids<'a>(
    shortcuts: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> HashSet<&'a str> {
    shortcuts
        .into_iter()
        .filter_map(|(id, trigger)| (!trigger.trim().is_empty()).then_some(id))
        .collect()
}

async fn register_portal_app(app: &AppHandle) -> Result<(), String> {
    static REGISTERED: OnceCell<()> = OnceCell::const_new();

    REGISTERED
        .get_or_try_init(|| async {
            let app_id = portal_app_id(&app.config().identifier)?;
            match ashpd::register_host_app(app_id).await {
                Ok(()) => Ok(()),
                // Older portal frontends identify host applications without the
                // Registry interface. Keep that compatibility path and let the
                // actual shortcut request determine whether identification works.
                Err(ashpd::Error::PortalNotFound(_)) => Ok(()),
                Err(error) => Err(format!(
                    "Failed to identify Kolboo to the desktop portal: {error}"
                )),
            }
        })
        .await
        .map(|_| ())
}

fn portal_app_id(identifier: &str) -> Result<AppID, String> {
    AppID::try_from(identifier).map_err(|error| {
        format!("Kolboo's application identifier is invalid for the desktop portal: {error}")
    })
}

fn collect_portal_shortcuts(cards: &[HotkeyShortcutCard]) -> Vec<PortalRegistration> {
    let mut registrations = Vec::new();
    let mut triggers = HashSet::new();

    for (index, card) in cards.iter().enumerate() {
        let Some(hotkey) = card.hotkey.as_ref() else {
            continue;
        };

        // Retain the same validation boundary used by the other desktop
        // adapters so unsupported settings do not reach the portal dialog.
        if let Err(error) = hotkey.to_shortcut() {
            log::warn!(
                "Invalid {} hotkey in settings store ({}); treating as disabled",
                action_label(card.kind),
                error
            );
            continue;
        }

        let trigger = match to_xdg_trigger(hotkey) {
            Ok(trigger) => trigger,
            Err(error) => {
                log::warn!(
                    "Unsupported {} Wayland hotkey ({}); treating as disabled",
                    action_label(card.kind),
                    error
                );
                continue;
            }
        };
        if !triggers.insert(trigger.to_ascii_lowercase()) {
            log::warn!("Duplicate Wayland hotkey detected; skipping duplicate registration");
            continue;
        }

        let id = portal_shortcut_id(card.kind, index, &trigger);
        let shortcut = NewShortcut::new(id.clone(), action_description(card.kind))
            .preferred_trigger(trigger.as_str());
        registrations.push(PortalRegistration {
            id,
            card_id: card.id.clone(),
            action: card.kind,
            shortcut,
        });
    }

    registrations
}

fn portal_shortcut_id(action: HotkeyAction, index: usize, trigger: &str) -> String {
    let trigger = trigger
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>();
    format!("{}-{index}-{trigger}", action_id(action))
}

fn action_id(action: HotkeyAction) -> &'static str {
    match action {
        HotkeyAction::Toggle => "toggle",
        HotkeyAction::StopAndSend => "stop-and-send",
        HotkeyAction::Hold => "hold",
        HotkeyAction::PasteLast => "paste-last",
        HotkeyAction::Retry => "retry",
        HotkeyAction::QuickAskHold => "quick-ask-hold",
        HotkeyAction::QuickAskToggle => "quick-ask-toggle",
        HotkeyAction::ShowWindow => "show-window",
    }
}

fn action_label(action: HotkeyAction) -> &'static str {
    match action {
        HotkeyAction::Toggle => "Toggle",
        HotkeyAction::StopAndSend => "StopAndSend",
        HotkeyAction::Hold => "Hold",
        HotkeyAction::PasteLast => "PasteLast",
        HotkeyAction::Retry => "Retry",
        HotkeyAction::QuickAskHold => "QuickAskHold",
        HotkeyAction::QuickAskToggle => "QuickAskToggle",
        HotkeyAction::ShowWindow => "ShowWindow",
    }
}

fn action_description(action: HotkeyAction) -> &'static str {
    match action {
        HotkeyAction::Toggle => "Start or stop voice dictation",
        HotkeyAction::StopAndSend => "Stop dictation, paste, and press Enter",
        HotkeyAction::Hold => "Hold to dictate",
        HotkeyAction::PasteLast => "Paste the last dictation",
        HotkeyAction::Retry => "Retry the last dictation",
        HotkeyAction::QuickAskHold => "Hold to use Quick Ask",
        HotkeyAction::QuickAskToggle => "Start or stop Quick Ask",
        HotkeyAction::ShowWindow => "Open Kolboo",
    }
}

/// Convert Kolboo/Tauri key names into the XKB identifiers required by the
/// freedesktop shortcut specification.
fn to_xdg_trigger(hotkey: &HotkeyConfig) -> Result<String, String> {
    let mut parts = Vec::with_capacity(hotkey.modifiers.len() + 1);
    for modifier in &hotkey.modifiers {
        let modifier = match modifier.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => "CTRL",
            "alt" => "ALT",
            "shift" => "SHIFT",
            "cmd" | "logo" | "meta" | "super" | "win" => "LOGO",
            "num" => "NUM",
            other => return Err(format!("unknown modifier {other}")),
        };
        parts.push(modifier.to_string());
    }

    parts.push(to_xkb_key_name(&hotkey.key)?);
    Ok(parts.join("+"))
}

fn to_xkb_key_name(key: &str) -> Result<String, String> {
    if key.len() == 1 {
        let character = key.chars().next().expect("single-character key");
        if character.is_ascii_alphabetic() {
            return Ok(character.to_ascii_lowercase().to_string());
        }
        if character.is_ascii_digit() {
            return Ok(character.to_string());
        }
    }

    if let Some(letter) = key.strip_prefix("Key") {
        if letter.len() == 1 && letter.chars().all(|value| value.is_ascii_alphabetic()) {
            return Ok(letter.to_ascii_lowercase());
        }
    }
    if let Some(digit) = key.strip_prefix("Digit") {
        if digit.len() == 1 && digit.chars().all(|value| value.is_ascii_digit()) {
            return Ok(digit.to_string());
        }
    }
    if let Some(number) = key.strip_prefix('F') {
        if number
            .parse::<u8>()
            .is_ok_and(|number| (1..=35).contains(&number))
        {
            return Ok(key.to_ascii_uppercase());
        }
    }
    if let Some(number) = key.strip_prefix("Numpad") {
        if number.len() == 1 && number.chars().all(|value| value.is_ascii_digit()) {
            return Ok(format!("KP_{number}"));
        }
    }

    let xkb_name = match key {
        "Space" => "space",
        "Backspace" => "BackSpace",
        "Tab" => "Tab",
        "Enter" => "Return",
        "Escape" => "Escape",
        "Delete" => "Delete",
        "Insert" => "Insert",
        "Home" => "Home",
        "End" => "End",
        "PageUp" => "Prior",
        "PageDown" => "Next",
        "CapsLock" => "Caps_Lock",
        "NumLock" => "Num_Lock",
        "ScrollLock" => "Scroll_Lock",
        "PrintScreen" => "Print",
        "Pause" => "Pause",
        "ArrowUp" => "Up",
        "ArrowDown" => "Down",
        "ArrowLeft" => "Left",
        "ArrowRight" => "Right",
        "Period" => "period",
        "Comma" => "comma",
        "Slash" => "slash",
        "Backslash" => "backslash",
        "Semicolon" => "semicolon",
        "Quote" => "apostrophe",
        "BracketLeft" => "bracketleft",
        "BracketRight" => "bracketright",
        "Backquote" => "grave",
        "Minus" => "minus",
        "Equal" => "equal",
        "NumpadAdd" => "KP_Add",
        "NumpadSubtract" => "KP_Subtract",
        "NumpadMultiply" => "KP_Multiply",
        "NumpadDivide" => "KP_Divide",
        "NumpadDecimal" => "KP_Decimal",
        "NumpadEnter" => "KP_Enter",
        "MediaPlay" | "MediaPlayPause" => "XF86AudioPlay",
        "MediaPause" => "XF86AudioPause",
        "MediaTrackNext" => "XF86AudioNext",
        "MediaTrackPrevious" => "XF86AudioPrev",
        "MediaStop" => "XF86AudioStop",
        "VolumeUp" => "XF86AudioRaiseVolume",
        "VolumeDown" => "XF86AudioLowerVolume",
        "VolumeMute" => "XF86AudioMute",
        "BrowserBack" => "XF86Back",
        "BrowserForward" => "XF86Forward",
        "BrowserRefresh" => "XF86Refresh",
        "BrowserStop" => "XF86Stop",
        "BrowserSearch" => "XF86Search",
        "BrowserFavorites" => "XF86Favorites",
        "BrowserHome" => "XF86HomePage",
        "LaunchMail" => "XF86Mail",
        "LaunchMediaPlayer" => "XF86AudioMedia",
        "Calculator" => "XF86Calculator",
        "BrightnessUp" => "XF86MonBrightnessUp",
        "BrightnessDown" => "XF86MonBrightnessDown",
        "MicMute" => "XF86AudioMicMute",
        "Eject" => "XF86Eject",
        "Sleep" => "XF86Sleep",
        "WakeUp" => "XF86WakeUp",
        "Power" => "XF86PowerOff",
        unsupported => return Err(format!("unsupported key {unsupported}")),
    };

    Ok(xkb_name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_window_has_a_distinct_portal_action_and_description() {
        assert_eq!(action_label(HotkeyAction::ShowWindow), "ShowWindow");
        assert_eq!(action_description(HotkeyAction::ShowWindow), "Open Kolboo");
        assert_eq!(
            portal_shortcut_id(HotkeyAction::ShowWindow, 0, "CTRL+ALT+k"),
            "show-window-0-ctrl_alt_k"
        );
        let cards = vec![HotkeyShortcutCard {
            id: "open".into(),
            kind: HotkeyAction::ShowWindow,
            hotkey: Some(hotkey(&["ctrl", "alt"], "KeyK")),
        }];
        let registrations = collect_portal_shortcuts(&cards);
        assert_eq!(registrations.len(), 1);
        assert_eq!(registrations[0].action, HotkeyAction::ShowWindow);
    }

    fn hotkey(modifiers: &[&str], key: &str) -> HotkeyConfig {
        HotkeyConfig {
            modifiers: modifiers
                .iter()
                .map(|modifier| modifier.to_string())
                .collect(),
            key: key.to_string(),
        }
    }

    #[test]
    fn converts_default_f3_to_xdg_syntax() {
        assert_eq!(to_xdg_trigger(&hotkey(&[], "F3")).unwrap(), "F3");
    }

    #[test]
    fn stop_and_send_f4_has_its_own_portal_binding() {
        let cards = [HotkeyShortcutCard {
            id: "send".into(),
            kind: HotkeyAction::StopAndSend,
            hotkey: Some(hotkey(&[], "F4")),
        }];
        let registrations = collect_portal_shortcuts(&cards);
        assert_eq!(registrations.len(), 1);
        assert_eq!(registrations[0].id, "stop-and-send-0-f4");
        assert_eq!(registrations[0].action, HotkeyAction::StopAndSend);
        assert_eq!(action_label(HotkeyAction::StopAndSend), "StopAndSend");
        assert_eq!(
            action_description(HotkeyAction::StopAndSend),
            "Stop dictation, paste, and press Enter"
        );
    }

    #[test]
    fn accepts_tauri_identifier_as_portal_app_id() {
        let app_id = portal_app_id("com.kolboo.app").unwrap();
        assert_eq!(app_id.as_ref(), "com.kolboo.app");
    }

    #[test]
    fn rejects_invalid_portal_app_id() {
        assert!(portal_app_id("kolboo").is_err());
    }

    #[test]
    fn converts_modifiers_and_common_tauri_keys() {
        assert_eq!(
            to_xdg_trigger(&hotkey(&["ctrl", "shift"], "KeyR")).unwrap(),
            "CTRL+SHIFT+r"
        );
        assert_eq!(
            to_xdg_trigger(&hotkey(&["super"], "ArrowUp")).unwrap(),
            "LOGO+Up"
        );
        assert_eq!(
            to_xdg_trigger(&hotkey(&["alt"], "Numpad1")).unwrap(),
            "ALT+KP_1"
        );
    }

    #[test]
    fn rejects_keys_the_portal_cannot_describe() {
        assert!(to_xdg_trigger(&hotkey(&[], "Copilot")).is_err());
        assert!(to_xdg_trigger(&hotkey(&["hyper"], "F3")).is_err());
    }

    #[test]
    fn shortcut_ids_change_when_the_binding_changes() {
        assert_ne!(
            portal_shortcut_id(HotkeyAction::Toggle, 0, "F3"),
            portal_shortcut_id(HotkeyAction::Toggle, 0, "CTRL+F3")
        );
    }

    #[test]
    fn ignores_portal_shortcuts_without_an_assigned_trigger() {
        let assigned = assigned_shortcut_ids([("toggle-0-f3", ""), ("retry-1-ctrl_f3", "Ctrl+F3")]);

        assert!(!assigned.contains("toggle-0-f3"));
        assert!(assigned.contains("retry-1-ctrl_f3"));
    }

    #[test]
    fn keeps_unassigned_cards_dispatchable_after_desktop_changes() {
        let registrations = collect_portal_shortcuts(&[
            HotkeyShortcutCard {
                id: "dictate".into(),
                kind: HotkeyAction::Toggle,
                hotkey: Some(hotkey(&[], "F3")),
            },
            HotkeyShortcutCard {
                id: "open".into(),
                kind: HotkeyAction::ShowWindow,
                hotkey: Some(hotkey(&["shift", "alt"], "F3")),
            },
        ]);
        let ids: HashMap<_, _> = registrations
            .iter()
            .map(|r| (r.id.clone(), r.card_id.clone()))
            .collect();
        let action_for = portal_actions(registrations);
        let open = ids.iter().find(|(_, card)| *card == "open").unwrap().0;
        let labels = assignment_labels(
            &ids,
            [
                ("toggle-0-f3", "  "),
                (open.as_str(), " F3 "),
                ("foreign", "F5"),
            ],
        );
        assert_eq!(
            labels,
            HashMap::from([("dictate".into(), None), ("open".into(), Some("F3".into()))])
        );
        assert_eq!(assignment_labels(&ids, []).get("open"), Some(&None));
        // The compositor can emit this ID after the user sets F3 in KDE.
        assert_eq!(action_for.get("toggle-0-f3"), Some(&HotkeyAction::Toggle));
        assert_eq!(action_for.get("unknown"), None);
    }
}
