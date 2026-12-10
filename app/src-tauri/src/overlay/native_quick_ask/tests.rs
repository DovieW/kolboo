use super::*;
use serde_json::json;

#[test]
fn click_away_uses_the_active_override_then_default_then_global() {
    let profiles = serde_json::from_value::<Vec<RewriteProgramPromptProfile>>(json!([
        {"id":"default","name":"Default","quick_ask_dismiss_mode":"auto"},
        {"id":"editor","name":"Editor","quick_ask_dismiss_mode":"manual"},
        {"id":"terminal","name":"Terminal"}
    ]))
    .unwrap();
    assert!(!effective_auto_dismiss(&profiles, Some("editor"), "auto"));
    assert!(effective_auto_dismiss(
        &profiles,
        Some("terminal"),
        "manual"
    ));
    assert!(effective_auto_dismiss(&profiles, None, "manual"));
    assert!(effective_auto_dismiss(&[], None, "auto"));
    assert!(!effective_auto_dismiss(&[], None, "manual"));
}

pub(crate) fn observed() -> Option<(String, String, String, bool)> {
    VIEW.with_borrow(|view| {
        let view = view.as_ref()?;
        let body = view
            .answer
            .text(&view.answer.start_iter(), &view.answer.end_iter(), false);
        Some((
            view.question.text().to_string(),
            view.status.text().to_string(),
            body.unwrap_or_default().to_string(),
            view.copy.is_sensitive(),
        ))
    })
}

pub(crate) fn copy_displayed_answer() -> Option<gtk::glib::GString> {
    let copy = VIEW.with_borrow(|view| view.as_ref().unwrap().copy.clone());
    copy.clicked();
    gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).wait_for_text()
}

pub(crate) fn close_displayed_answer() {
    fn find_close(widget: gtk::Widget) -> Option<gtk::Button> {
        if let Ok(button) = widget.clone().downcast::<gtk::Button>() {
            return (button.label().as_deref() == Some("Close")).then_some(button);
        }
        widget
            .downcast::<gtk::Container>()
            .ok()?
            .children()
            .into_iter()
            .find_map(find_close)
    }
    let root = VIEW.with_borrow(|view| view.as_ref().unwrap().window.child().unwrap());
    find_close(root).unwrap().clicked();
}

pub(crate) fn send_key(window: &gtk::ApplicationWindow, keyval: u32) -> bool {
    use gtk::glib::translate::ToGlibPtr;
    let event = gdk::Event::new(gdk::EventType::KeyPress);
    let data: *mut gdk::ffi::GdkEvent = event.to_glib_none().0;
    let surface = window.window().unwrap();
    // This private synthetic event has the KeyPress discriminator, so its
    // key field is initialized. No keyboard events leave the test display.
    unsafe {
        (*data).key.window = surface.to_glib_full();
        (*data).key.keyval = keyval;
    }
    window.emit_by_name::<bool>("key-press-event", &[&event])
}

pub(crate) fn reject_destroyed_window(app: &AppHandle, window: &tauri::Window) {
    assert!(attach_view_or_destroy(app, window, false).is_err());
    assert!(
        observed().is_none(),
        "attachment failure must not install any widgets"
    );
}
