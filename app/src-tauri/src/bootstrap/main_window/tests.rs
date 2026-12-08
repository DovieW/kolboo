use super::*;
use crate::overlay::layout::effective_layout_scale;
use tauri::test::{mock_builder, mock_context, noop_assets};

fn sample(width: u32, height: u32, scale: f64) -> WindowSample {
    WindowSample {
        size: PhysicalSize::new(width, height),
        scale,
        maximized: false,
        minimized: false,
        fullscreen: false,
    }
}

#[test]
fn fractional_xwayland_uses_content_dpi_not_integer_native_scale() {
    let scale = effective_layout_scale(1.0, Some(1.75));
    let bounds = SavedWindow::default().bounds(PhysicalSize::new(2880, 1758), scale);
    assert_eq!(bounds.size, PhysicalSize::new(2240, 1400));
    assert_eq!(bounds.minimum, PhysicalSize::new(1120, 700));
    assert_eq!(f64::from(bounds.size.width) / scale, 1280.0);
}

#[test]
fn missing_work_area_falls_back_to_monitor_without_discarding_valid_panels() {
    let monitor = PhysicalSize::new(2880, 1800);
    let area = PhysicalSize::new(2880, 1758);
    assert_eq!(work_area_size(area, monitor), area);
    assert_eq!(work_area_size(PhysicalSize::new(0, 1758), monitor), monitor);
    assert_eq!(work_area_size(PhysicalSize::new(2880, 0), monitor), monitor);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires an isolated X11 display and window manager; see cargo:test:window-native"]
#[allow(deprecated)] // Bounded native polling; never used in production/default unit tests.
fn native_window_manager_integration() {
    use crate::state::AppState;
    use std::time::{Duration, Instant};
    use tauri::{Listener, Manager, WebviewWindowBuilder, WindowEvent};

    assert_eq!(
        std::env::var("KOLBOO_NATIVE_WINDOW_TEST").as_deref(),
        Ok("1"),
        "Run only through the isolated native-window test runner"
    );
    crate::text::selection_probe::tests::native_selection_probe_copy_transaction();
    crate::audio_capture::native_inputs();
    crate::audio_capture::computer_audio::tests::native_helper_exit();
    let history_directory = tempfile::tempdir().unwrap();
    let (mut native_context, updater_server) = crate::automatic_updates::tests::native_context();
    native_context.config_mut().app.windows =
        serde_json::from_str::<tauri::Config>(include_str!("../../../tauri.conf.json"))
            .unwrap()
            .app
            .windows;
    let mut app = tauri::Builder::<tauri::Wry>::default()
        .any_thread()
        .manage(AppState::default())
        .manage(crate::sessions::quick_ask::QuickAskSessions::default())
        .manage(crate::state::QuickAskConversationMemory::default())
        .manage(crate::state::TrayKeepAlive::default())
        .manage(crate::state::MicTestMeterState::default())
        .manage(crate::recordings::RecordingStore::new(
            history_directory.path().into(),
        ))
        .manage(crate::history::HistoryStorage::new(
            history_directory.path().into(),
        ))
        .plugin(tauri_plugin_store::Builder::new().build())
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(crate::automatic_updates::init())
        .invoke_handler(tauri::generate_handler![
            crate::automatic_updates::get_update_status,
            crate::automatic_updates::check_for_updates,
            crate::automatic_updates::install_update,
            crate::commands::licensing::email_code::license_request_email_code,
            crate::commands::licensing::email_code::license_verify_email_code,
            crate::commands::licensing::license_cancel_login,
            crate::commands::config::get_model_selection_settings,
            crate::commands::config::get_available_providers,
            crate::commands::config::sync_pipeline_config,
            crate::commands::settings::settings_apply_patch,
            crate::commands::llm::llm_complete,
            crate::commands::llm::iterate_rewrite_prompt,
            crate::commands::llm::test_rewrite_with_prompt,
        ])
        .build(native_context)
        .unwrap();
    assert!(
        app.get_webview_window("main").is_none(),
        "tray-only launch creates no main page"
    );
    {
        use tauri_plugin_autostart::ManagerExt;
        // All OS registration writes target this fixture's private XDG config.
        let launch = app.autolaunch();
        launch.disable().unwrap();
        crate::bootstrap::startup::initialize_start_at_login(app.handle(), true);
        assert!(
            launch.is_enabled().unwrap(),
            "new installs default to login startup"
        );
        launch.disable().unwrap();
        crate::bootstrap::startup::initialize_start_at_login(app.handle(), false);
        assert!(
            !launch.is_enabled().unwrap(),
            "an upgrade must preserve an opt-out"
        );
    }
    crate::automatic_updates::tests::native_quit(&mut app, &updater_server);
    crate::commands::diagnostics::tests::native_private_archive(app.handle());
    crate::sessions::quick_ask::tests::native_cancel(app.handle());
    crate::pipeline::native_model_actions(app.handle());
    crate::bootstrap::tray_controls::tests::native_controls(app.handle());
    static MENU_FAILURE_ATTEMPTS: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);
    fn failed_menu(_app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
        MENU_FAILURE_ATTEMPTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(tauri::Error::FailedToReceiveMessage)
    }
    // Inject only the native construction failure, not the refresh lifecycle.
    // Failure must release ownership so the next real menu rebuild can run.
    crate::bootstrap::refresh_tray_menu(app.handle(), failed_menu);
    let refresh_deadline = Instant::now() + Duration::from_secs(5);
    while app
        .state::<crate::state::TrayKeepAlive>()
        .refresh
        .is_running_for_test()
    {
        assert!(
            Instant::now() < refresh_deadline,
            "failed menu construction cannot spin forever"
        );
        app.run_iteration(|_, _| {});
    }
    assert_eq!(
        MENU_FAILURE_ATTEMPTS.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    crate::bootstrap::tray_controls::on_menu_event(
        app.handle(),
        tauri::menu::MenuEvent {
            id: tauri::menu::MenuId::new("tray-refresh"),
        },
    );
    let refresh_deadline = Instant::now() + Duration::from_secs(5);
    while app
        .state::<crate::state::TrayKeepAlive>()
        .refresh
        .is_running_for_test()
    {
        assert!(
            Instant::now() < refresh_deadline,
            "refresh without a retained tray must finish"
        );
        app.run_iteration(|_, _| {});
    }
    crate::bootstrap::setup_tray(app.handle()).unwrap();
    crate::bootstrap::tray_controls::on_menu_event(
        app.handle(),
        tauri::menu::MenuEvent {
            id: tauri::menu::MenuId::new("tray-refresh"),
        },
    );
    crate::bootstrap::tray_controls::on_menu_event(
        app.handle(),
        tauri::menu::MenuEvent {
            id: tauri::menu::MenuId::new("tray-mic::missing"),
        },
    );
    let refresh_deadline = Instant::now() + Duration::from_secs(5);
    while app
        .state::<crate::state::TrayKeepAlive>()
        .refresh
        .is_running_for_test()
    {
        assert!(
            Instant::now() < refresh_deadline,
            "tray refresh must complete"
        );
        app.run_iteration(|_, _| {});
    }
    crate::history_request_lifecycle::tests::native_superseded_history(app.handle());
    crate::pipeline::native_streaming_consumer(app.handle());
    crate::text::live_target::native_test(app.handle());
    crate::audio_capture::native_null_pcm_callbacks();
    crate::pipeline::native_recording_output(app.handle());
    crate::pipeline::native_completed_upload_retry(app.handle());
    crate::pipeline::native_capture_health(&mut app);
    crate::sessions::normal_dictation_output::tests::native_output_warning(app.handle());
    crate::secrets::native_tests::native_wallet_reads(app.handle());
    // A real GTK screen with controlled fractional DPI, not a fake Window.
    gdk::Screen::default().unwrap().set_resolution(168.0);
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .visible(false)
        .build()
        .unwrap();
    super::native::setup(app.handle());
    assert!(!window.is_visible().unwrap());
    assert!(crate::bootstrap::main_window_operations_succeeded(&window, &[]), "a live hidden page must not be reported as a native presentation failure before asynchronous mapping");
    window.show().unwrap();
    assert!(
        super::native::create(app.handle()).is_err(),
        "a real duplicate-label build reports a recoverable creation failure"
    );
    assert!(app
        .state::<AppState>()
        .main_window_failure_reported
        .load(std::sync::atomic::Ordering::SeqCst));
    assert!(
        !crate::bootstrap::report_main_window_result(app.handle(), false),
        "the same failure episode is not reported twice"
    );
    let store = open_store(app.handle(), STORE_FILE).unwrap();
    let pump = |operation: &str,
                app: &mut tauri::App<tauri::Wry>,
                predicate: &dyn Fn(&tauri::App<tauri::Wry>) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !predicate(app) {
            assert!(
                Instant::now() < deadline,
                "native window operation '{operation}' did not settle"
            );
            app.run_iteration(|_, event| {
                if let tauri::RunEvent::ExitRequested { api, .. } = event {
                    api.prevent_exit();
                }
            });
        }
    };
    pump("initial fractional-DPI size", &mut app, &|_| {
        window.inner_size().unwrap() == PhysicalSize::new(2240, 1400)
    });
    // Exercise the actual cross-platform shortcut dispatcher, including saved
    // card decoding and release-only events. No real desktop key is registered.
    {
        use tauri_plugin_global_shortcut::{Shortcut, ShortcutEvent, ShortcutState};
        let settings = app.store("settings.json").unwrap();
        let card = crate::settings::HotkeyShortcutCard {
            id: "open-window-test".into(),
            kind: crate::settings::HotkeyAction::ShowWindow,
            hotkey: Some(crate::settings::HotkeyConfig {
                modifiers: vec!["ctrl".into(), "alt".into()],
                key: "KeyK".into(),
            }),
        };
        settings.set("hotkey_shortcuts", serde_json::json!([card]));
        let shortcut: Shortcut = "Ctrl+Alt+KeyK".parse().unwrap();
        window.hide().unwrap();
        pump("hide before open shortcut", &mut app, &|_| {
            !window.is_visible().unwrap()
        });
        crate::shortcuts::handle_shortcut_event(
            app.handle(),
            &shortcut,
            &ShortcutEvent {
                id: shortcut.id(),
                state: ShortcutState::Released,
            },
        );
        assert!(
            !window.is_visible().unwrap(),
            "release must not open a window"
        );
        crate::shortcuts::handle_shortcut_event(
            app.handle(),
            &shortcut,
            &ShortcutEvent {
                id: shortcut.id(),
                state: ShortcutState::Pressed,
            },
        );
        pump("open via saved shortcut", &mut app, &|_| {
            window.is_visible().unwrap()
        });
        assert!(!app
            .state::<AppState>()
            .is_recording
            .load(std::sync::atomic::Ordering::SeqCst));
        app.state::<AppState>()
            .paste_key_held
            .store(true, std::sync::atomic::Ordering::SeqCst);
        crate::shortcuts::handle_hotkey_action_event(
            app.handle(),
            crate::settings::HotkeyAction::PasteLast,
            false,
        );
        assert!(!app
            .state::<AppState>()
            .paste_key_held
            .load(std::sync::atomic::Ordering::SeqCst));
        settings.delete("hotkey_shortcuts");
    }
    native_overlay_startup_overlap(&mut app);
    crate::commands::overlay::tests::native_hover_lifecycle(&mut app);
    crate::pipeline::tests::native_overlay_fixture(
        &mut app,
        crate::overlay::native_recording::tests::native_recording_lifecycle,
    );
    crate::sessions::quick_ask::tests::native_lazy_lifecycle(&mut app);
    window
        .set_size(tauri::Size::Physical(PhysicalSize::new(1925, 1225)))
        .unwrap();
    pump("persist resized dimensions", &mut app, &|_| {
        read_state(&store).width == 1100.0 && read_state(&store).height == 700.0
    });
    assert_eq!(read_state(&store).width, 1100.0);
    window.maximize().unwrap();
    pump("persist maximize", &mut app, &|_| {
        read_state(&store).maximized
    });
    assert_eq!(
        (read_state(&store).width, read_state(&store).height),
        (1100.0, 700.0)
    );
    store.save().unwrap();
    window.close().unwrap();
    pump("close original window", &mut app, &|app| {
        app.get_webview_window("main").is_none()
    });
    assert_eq!(
        app.store("settings.json")
            .unwrap()
            .get("hotkey_debug_enabled"),
        Some(serde_json::json!(false))
    );
    // Multiple GUI-thread requests must not launch duplicate builders, or show
    // a registered page before geometry and close behavior are configured.
    app.state::<AppState>()
        .main_window_creating
        .store(true, std::sync::atomic::Ordering::SeqCst);
    crate::bootstrap::show_main_window(
        app.handle(),
        "native-in-progress",
        Some(crate::events::EVENT_SINGLE_INSTANCE_ACTIVATED),
    );
    assert!(app.get_webview_window("main").is_none());
    app.state::<AppState>()
        .main_window_creating
        .store(false, std::sync::atomic::Ordering::SeqCst);
    fn exhausted_thread_resources(
        _task: crate::bootstrap::MainWindowTask,
    ) -> std::io::Result<std::thread::JoinHandle<()>> {
        Err(std::io::ErrorKind::WouldBlock.into())
    }
    crate::bootstrap::show_main_window_with_spawner(
        app.handle(),
        "native-thread-exhaustion",
        None,
        exhausted_thread_resources,
    );
    assert!(app.get_webview_window("main").is_none());
    assert!(
        !app.state::<AppState>()
            .main_window_creating
            .load(std::sync::atomic::Ordering::SeqCst),
        "failed OS thread creation releases the gate so reopening can retry"
    );
    let (activated, activation) = std::sync::mpsc::channel();
    let activation_app = app.handle().clone();
    let activation_listener = app.listen("native-main-created", move |_| {
        activated
            .send(activation_app.get_webview_window("main").is_some())
            .unwrap();
    });
    crate::bootstrap::show_main_window(
        app.handle(),
        "native-window-test",
        Some("native-main-created"),
    );
    crate::bootstrap::show_main_window(app.handle(), "native-window-test-repeat", None);
    pump("recreate maximized window", &mut app, &|app| {
        app.get_webview_window("main")
            .is_some_and(|window| window.is_maximized().ok() == Some(true))
    });
    let recreated = app.get_webview_window("main").unwrap();
    pump("notify after cold main creation", &mut app, &|_| {
        activation.try_recv().is_ok_and(|exists| exists)
    });
    app.unlisten(activation_listener);
    app.store("settings.json")
        .unwrap()
        .set("hotkey_debug_enabled", serde_json::json!(true));
    recreated.unmaximize().unwrap();
    pump("restore normal dimensions", &mut app, &|_| {
        !read_state(&store).maximized
            && recreated.inner_size().unwrap() == PhysicalSize::new(1925, 1225)
    });
    assert_eq!(
        (read_state(&store).width, read_state(&store).height),
        (1100.0, 700.0)
    );

    // Corrupt only this test's Store resource registry. The real failed-open
    // path must still restore usable default dimensions rather than block UI.
    // Other native checks create settings.json too. Resource iteration order
    // is unspecified; select this exact Store rather than the first Store.
    let settings_store = app.store("settings.json").unwrap();
    let resources = app.resources_table();
    let rid = resources
        .names()
        .find_map(|(rid, _)| {
            resources
                .get::<Store<tauri::Wry>>(rid)
                .ok()
                .filter(|candidate| Arc::ptr_eq(candidate, &store))
                .map(|_| rid)
        })
        .expect("main-window Store must be registered");
    drop(resources);
    let taken = app.resources_table().take_any(rid).unwrap();
    assert!(open_store(app.handle(), STORE_FILE).is_err());
    assert!(Arc::ptr_eq(
        &app.store("settings.json").unwrap(),
        &settings_store
    ));
    super::native::configure(&recreated);
    pump(
        "restore defaults after failed store open",
        &mut app,
        &|_| recreated.inner_size().unwrap() == PhysicalSize::new(2240, 1400),
    );
    drop(taken);
    let repaired = app.store_builder(STORE_FILE).create_new().build().unwrap();
    let path = app.path().app_data_dir().unwrap().join(STORE_FILE);
    if path.is_file() {
        std::fs::remove_file(&path).unwrap();
    }
    std::fs::create_dir(&path).unwrap();
    super::native::handle_event(&recreated, &repaired, &WindowEvent::Destroyed);
    assert_eq!(read_state(&repaired).width, 1280.0);
    std::fs::remove_dir(&path).unwrap();
    repaired.save().unwrap();
    recreated.close().unwrap();
    pump("close recreated window", &mut app, &|app| {
        app.get_webview_window("main").is_none()
    });
    assert!(
        recreated.is_visible().is_err(),
        "the destroyed native window cannot be queried"
    );
    let queued_show = recreated.show();
    let shown = crate::bootstrap::main_window_operations_succeeded(&recreated, &[queued_show]);
    assert!(
        !shown,
        "a queued setter acknowledgment cannot establish successful presentation"
    );
    assert!(crate::bootstrap::report_main_window_result(
        app.handle(),
        shown
    ));
    assert!(!crate::bootstrap::report_main_window_result(
        app.handle(),
        false
    ));
    assert_eq!(
        app.store("settings.json")
            .unwrap()
            .get("hotkey_debug_enabled"),
        Some(serde_json::json!(false))
    );
    // Destroyed handles return an OS error. Capture must keep the last valid
    // preference and failed restore must not panic while attaching cleanup.
    super::native::handle_event(&recreated, &repaired, &WindowEvent::Destroyed);
    super::native::configure(&recreated);
    assert_eq!(read_state(&repaired).width, 1280.0);

    // Recreated windows retain Exit behavior as well as ordinary close-to-tray.
    // The isolated event loop prevents the requested process exit.
    crate::bootstrap::show_main_window(app.handle(), "native-exit-policy", None);
    pump("open for exit policy", &mut app, &|app| {
        app.get_webview_window("main").is_some()
            && !app
                .state::<AppState>()
                .main_window_creating
                .load(std::sync::atomic::Ordering::SeqCst)
    });
    assert!(
        !app.state::<AppState>()
            .main_window_failure_reported
            .load(std::sync::atomic::Ordering::SeqCst),
        "a successful show starts a new failure-reporting episode"
    );
    let settings = app.store("settings.json").unwrap();
    settings.set(
        "main_window_close_behavior",
        serde_json::json!("exit_program"),
    );
    let exit_window = app.get_webview_window("main").unwrap();
    exit_window.close().unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let exit_requested = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    while !exit_requested.load(std::sync::atomic::Ordering::SeqCst) {
        assert!(
            Instant::now() < deadline,
            "recreated window must request exit"
        );
        let observed = exit_requested.clone();
        app.run_iteration(move |_, event| {
            if let tauri::RunEvent::ExitRequested { api, .. } = event {
                observed.store(true, std::sync::atomic::Ordering::SeqCst);
                api.prevent_exit();
            }
        });
    }
    assert!(
        app.get_webview_window("main").is_some(),
        "Exit prevents the ordinary close"
    );
    settings.set(
        "main_window_close_behavior",
        serde_json::json!("minimize_to_tray"),
    );
    exit_window.close().unwrap();
    pump("close after rejected exit", &mut app, &|app| {
        app.get_webview_window("main").is_none()
    });
}

/// Reproduce startup's GUI-thread layout overlapping renderer IPC on a worker.
/// Uses real synchronous Wry monitor getters and the real layout mutex. This
/// opt-in native stress check is bounded by the isolated runner, not a sleep in
/// the ordinary unit suite. Windows acceptance remains a separate requirement.
#[cfg(target_os = "linux")]
#[allow(deprecated)]
fn native_overlay_startup_overlap(app: &mut tauri::App<tauri::Wry>) {
    use crate::{commands::overlay::apply_overlay_layout, overlay::layout::WidgetLayout};
    use std::time::{Duration, Instant};
    use tauri::{Listener, Manager, WebviewWindowBuilder};

    let overlay = WebviewWindowBuilder::new(app.handle(), "overlay", Default::default())
        .visible(false)
        .build()
        .unwrap();
    let (published, frames) = std::sync::mpsc::sync_channel(1);
    let listener = overlay.listen(crate::events::EVENT_OVERLAY_AUDIO_LEVEL, move |event| {
        let _ = published.try_send(event.payload().to_owned());
    });
    crate::overlay::publish_overlay_frame(
        app.handle(),
        crate::OverlayAudioLevelPayload {
            seq: 17,
            rms: 0.12,
            peak: 0.5,
            wave_seq: None,
            mins: None,
            maxes: None,
        },
    );
    let frame = frames.recv_timeout(Duration::from_secs(2)).unwrap();
    let frame: serde_json::Value = serde_json::from_str(&frame).unwrap();
    assert_eq!(frame["seq"], 17);
    overlay.unlisten(listener);
    let settings = app.store("settings.json").unwrap();
    settings.set("widget_position", serde_json::json!("bottom-center"));
    settings.set("overlay_monitor_target", serde_json::json!("main"));
    for _ in 0..16 {
        let handle = app.handle().clone();
        let (started_tx, started_rx) = std::sync::mpsc::sync_channel(1);
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            done_tx
                .send(apply_overlay_layout(&handle, WidgetLayout::Compact))
                .unwrap();
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // Let the worker reach the synchronous monitor request before pumping
        // the GUI queue. With the old ordering it owns the mutex at this point;
        // the GUI startup layout below then deadlocks against that worker.
        let deadline = Instant::now() + Duration::from_millis(8);
        let mut worker_holds_layout_lock = false;
        while Instant::now() < deadline {
            if app
                .state::<crate::state::AppState>()
                .overlay_layout_lock
                .try_lock()
                .is_err()
            {
                worker_holds_layout_lock = true;
                break;
            }
            std::thread::yield_now();
        }
        assert!(
            !worker_holds_layout_lock,
            "worker owns overlay mutex before the GUI can service its monitor request"
        );
        apply_overlay_layout(app.handle(), WidgetLayout::Expanded).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(result) = done_rx.try_recv() {
                result.unwrap();
                break;
            }
            assert!(Instant::now() < deadline, "worker overlay layout stalled");
            app.run_iteration(|_, _| {});
        }
        worker.join().unwrap();
        assert!(!app
            .state::<crate::state::AppState>()
            .overlay_expanded
            .load(std::sync::atomic::Ordering::SeqCst));
        let cached = *app
            .state::<crate::state::AppState>()
            .overlay_last_applied_rect
            .lock()
            .unwrap();
        let (_, _, width, height) = cached.unwrap();
        assert_eq!(width, height, "compact overlay must finish square");
    }
    overlay.close().unwrap();
}

#[test]
fn windows_and_retina_native_scale_is_not_applied_twice() {
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
        let bounds = SavedWindow::default().bounds(
            PhysicalSize::new(5120, 2880),
            effective_layout_scale(scale, None),
        );
        assert_eq!(f64::from(bounds.size.width), 1280.0 * scale);
        assert_eq!(f64::from(bounds.size.height), 800.0 * scale);
    }
    assert_eq!(effective_layout_scale(2.0, Some(1.75)), 2.0);
}

#[test]
fn resized_preferences_survive_scaling_changes_and_small_screens() {
    let state = SavedWindow::default()
        .capture(sample(2100, 1400, 1.75))
        .unwrap();
    assert_eq!((state.width, state.height), (1200.0, 800.0));
    assert_eq!(
        state.bounds(PhysicalSize::new(1920, 1080), 1.0).size,
        PhysicalSize::new(1200, 800)
    );
    let small = state.bounds(PhysicalSize::new(1024, 768), 2.0);
    assert_eq!(small.size, PhysicalSize::new(928, 672));
    assert_eq!(small.minimum, PhysicalSize::new(928, 672));
    assert_eq!(
        state.bounds(PhysicalSize::new(0, 0), 1.0).size,
        PhysicalSize::new(1, 1)
    );
}

#[test]
fn maximizing_minimizing_and_fullscreen_never_erase_normal_dimensions() {
    let original = SavedWindow {
        width: 1100.0,
        height: 700.0,
        maximized: false,
    };
    let mut maximized = sample(2880, 1758, 1.75);
    maximized.maximized = true;
    let remembered = original.capture(maximized).unwrap();
    assert_eq!(
        remembered,
        SavedWindow {
            maximized: true,
            ..original
        }
    );
    let mut minimized = sample(0, 0, 1.75);
    minimized.minimized = true;
    assert_eq!(remembered.capture(minimized), None);
    let mut fullscreen = sample(2880, 1800, 1.75);
    fullscreen.fullscreen = true;
    assert_eq!(remembered.capture(fullscreen), None);
    let restored = remembered.capture(sample(1925, 1225, 1.75)).unwrap();
    assert_eq!(restored, original);
    assert_eq!(original.capture(sample(1100, 700, 1.0)), None);
}

#[test]
fn transient_zero_dimensions_or_invalid_measurements_are_ignored() {
    for value in [
        sample(0, 0, 1.0),
        sample(100, 500, 1.0),
        sample(500, 100, 1.0),
        sample(20000, 500, 1.0),
        sample(500, 20000, 1.0),
        sample(1280, 800, 0.0),
        sample(1280, 800, f64::NAN),
    ] {
        assert_eq!(SavedWindow::default().capture(value), None);
    }
}

#[test]
fn actual_store_persists_size_and_maximize_across_recreation_without_settings() {
    let directory = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .plugin(tauri_plugin_store::Builder::new().build())
        .build(mock_context(noop_assets()))
        .unwrap();
    let path = directory.path().join(STORE_FILE);
    let store = open_store(app.handle(), &path).unwrap();
    assert_eq!(read_state(&store), SavedWindow::default());
    remember(&store, sample(2100, 1400, 1.75));
    let mut maximized = sample(2880, 1758, 1.75);
    maximized.maximized = true;
    remember(&store, maximized);
    remember(&store, sample(0, 0, 1.75));
    store.save().unwrap();
    // A fresh application/store is the real disk boundary, not a mocked saver.
    let restarted = mock_builder()
        .plugin(tauri_plugin_store::Builder::new().build())
        .build(mock_context(noop_assets()))
        .unwrap();
    let loaded = open_store(restarted.handle(), &path).unwrap();
    let state = read_state(&loaded);
    assert_eq!(
        state,
        SavedWindow {
            width: 1200.0,
            height: 800.0,
            maximized: true
        }
    );
    assert_eq!(
        state.bounds(PhysicalSize::new(5120, 2880), 2.0).size,
        PhysicalSize::new(2400, 1600)
    );
    assert!(!directory.path().join("settings.json").exists());
    assert_eq!(loaded.keys(), vec![STATE_KEY]);
}

#[test]
fn malformed_preferences_fall_back_and_write_errors_do_not_erase_in_memory_state() {
    let directory = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .plugin(tauri_plugin_store::Builder::new().build())
        .build(mock_context(noop_assets()))
        .unwrap();
    let path = directory.path().join(STORE_FILE);
    let store = open_store(app.handle(), &path).unwrap();
    for raw in [
        serde_json::json!("bad"),
        serde_json::json!({"width": 0, "height": 800, "maximized": true}),
        serde_json::json!({"width": 1280, "height": 1, "maximized": false}),
    ] {
        store.set(STATE_KEY, raw);
        assert_eq!(read_state(&store), SavedWindow::default());
    }
    remember(&store, sample(1000, 650, 1.0));
    std::fs::create_dir(&path).unwrap();
    assert!(store.save().is_err());
    assert_eq!(read_state(&store).width, 1000.0);
    std::fs::remove_dir(&path).unwrap();
    store.save().unwrap();
    assert!(path.is_file());
}
