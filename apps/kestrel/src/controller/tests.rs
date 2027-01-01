//! Tests for the shared controller: presenting, close handling, dispatch,
//! and the tick lifecycle.

use super::snippets::SnippetsOperation;
use super::tick::TickUpdate;
use super::{
    ApplicationController, CloseOutcome, ControllerContext, ControllerOperation, RefreshResult,
    TargetedPanel, close_outcome, feature_focus_target, is_local_file_uri,
};
use kestrel::{MonitorReadout, PanelMoveDirection};
use kestrel_core::{ApplicationConfiguration, CloseAction};

struct SilentNotifier;

impl kestrel_platform::notifications::AlertNotifier for SilentNotifier {
    fn notify(
        &self,
        _: &kestrel_platform::notifications::AlertNotification,
    ) -> Result<(), kestrel_platform::notifications::NotificationError> {
        Ok(())
    }
}

/// Builds a controller with no window; workers publish to `refresh_results`.
fn controller_for(
    configuration: &ApplicationConfiguration,
    refresh_results: async_channel::Sender<RefreshResult>,
) -> (
    std::rc::Rc<ApplicationController>,
    async_channel::Receiver<TickUpdate>,
) {
    let mut runtime = kestrel::ApplicationRuntime::new(configuration, None)
        .expect("built-in features have valid IDs");
    runtime.start();
    controller_with_runtime(runtime, configuration, refresh_results)
}

fn controller_with_runtime(
    runtime: kestrel::ApplicationRuntime,
    configuration: &ApplicationConfiguration,
    refresh_results: async_channel::Sender<RefreshResult>,
) -> (
    std::rc::Rc<ApplicationController>,
    async_channel::Receiver<TickUpdate>,
) {
    let (commands, _command_receiver) = async_channel::unbounded();
    let (tick_results, tick_receiver) = async_channel::unbounded();
    let (window_switcher_results, _window_switcher_receiver) = async_channel::unbounded();
    let (update_results, _update_receiver) = async_channel::unbounded();
    let (update_install_results, update_install_receiver) = async_channel::unbounded();
    let controller = ApplicationController::new(
        runtime,
        configuration.clone(),
        Vec::new(),
        ControllerContext {
            config_path: None,
            offer_setup: false,
            refresh_results,
            tick_results,
            window_switcher_results,
            update_results,
            update_install_results,
            update_install_receiver,
            commands,
            notifier: std::sync::Arc::new(SilentNotifier),
            capture_notifier: std::sync::Arc::new(
                kestrel_platform::notifications::DesktopNotifier::new(),
            ),
            status_notifier: None,
            appearance: std::rc::Rc::new(kestrel::appearance::AppearanceStyles::new()),
        },
    );
    (controller, tick_receiver)
}

#[test]
fn local_files_go_to_the_file_launcher_and_links_to_the_uri_launcher() {
    for (uri, local) in [
        ("file:///home/user/Videos/Kestrel", true),
        ("FILE:///tmp/take.webm", true),
        ("https://github.com/kamleshkc2002/kestrel/releases", false),
        ("mailto:someone@example.org", false),
        ("file:", false),
        ("", false),
    ] {
        assert_eq!(is_local_file_uri(uri), local, "{uri}");
    }
}

#[test]
fn close_decision_asks_once_and_ignores_a_second_request() {
    for (action, dialog_open, expected) in [
        (CloseAction::Ask, false, CloseOutcome::Ask),
        (CloseAction::Ask, true, CloseOutcome::Ignore),
        (CloseAction::Minimize, false, CloseOutcome::Minimize),
        (CloseAction::Minimize, true, CloseOutcome::Minimize),
        (CloseAction::Quit, false, CloseOutcome::QuitApplication),
        (CloseAction::Quit, true, CloseOutcome::QuitApplication),
    ] {
        assert_eq!(
            close_outcome(action, dialog_open),
            expected,
            "{action:?} with dialog open: {dialog_open}"
        );
    }
}

#[test]
fn close_save_starts_only_when_no_operation_runs() {
    use super::{AfterCloseSave, CloseSaveStep, ParkedCloseSave, close_save_step};

    let minimize = ParkedCloseSave {
        action: CloseAction::Minimize,
        after: None,
    };
    let quit = ParkedCloseSave {
        action: CloseAction::Quit,
        after: Some(AfterCloseSave::Quit),
    };
    for (busy, parked, expected) in [
        (false, None, CloseSaveStep::Idle),
        (true, None, CloseSaveStep::Idle),
        (false, Some(minimize), CloseSaveStep::Start(minimize)),
        (true, Some(minimize), CloseSaveStep::Park(minimize)),
        (false, Some(quit), CloseSaveStep::Start(quit)),
        (true, Some(quit), CloseSaveStep::Park(quit)),
    ] {
        assert_eq!(
            close_save_step(busy, parked),
            expected,
            "busy: {busy}, parked: {parked:?}"
        );
    }
}

#[test]
fn monitor_readout_movement_is_bounded_and_deterministic() {
    let mut readouts = vec![MonitorReadout::Cpu, MonitorReadout::Memory];
    assert!(!kestrel::move_entry(
        &mut readouts,
        &MonitorReadout::Cpu,
        PanelMoveDirection::Up
    ));
    assert!(kestrel::move_entry(
        &mut readouts,
        &MonitorReadout::Cpu,
        PanelMoveDirection::Down
    ));
    assert_eq!(readouts, vec![MonitorReadout::Memory, MonitorReadout::Cpu]);
    assert!(!kestrel::move_entry(
        &mut readouts,
        &MonitorReadout::Cpu,
        PanelMoveDirection::Down
    ));
}

/// Disabled ticks spawn no worker or result; enabled ticks still sample.
#[test]
fn monitor_ticks_are_inert_while_the_feature_is_disabled() {
    use kestrel_platform::system_monitor::FEATURE_ID as SYSTEM_MONITOR_ID;

    let (disabled_refresh, _disabled_refresh_receiver) = async_channel::unbounded();
    let (disabled, disabled_receiver) =
        controller_for(&ApplicationConfiguration::default(), disabled_refresh);
    assert_eq!(
        disabled.request_tick(),
        super::tick::TICK_IDLE_INTERVAL,
        "a tick with nothing to poll runs at the slow pace"
    );
    assert!(
        !disabled.monitoring.get(),
        "a disabled monitor must not start a sampling worker"
    );
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(
        disabled_receiver.try_recv().is_err(),
        "a disabled monitor must not publish a sample"
    );

    let mut configuration = ApplicationConfiguration::default();
    configuration
        .set_feature_enabled(SYSTEM_MONITOR_ID, true)
        .expect("feature ID is valid");
    let (enabled_refresh, _enabled_refresh_receiver) = async_channel::unbounded();
    let (enabled, enabled_receiver) = controller_for(&configuration, enabled_refresh);
    // The first tick runs at the startup pace; later ones follow the
    // interval the previous sample reported.
    assert_eq!(enabled.request_tick(), super::tick::TICK_INTERVAL);
    assert!(
        enabled.monitoring.get(),
        "an enabled monitor samples on the next tick"
    );
    assert!(
        enabled_receiver.recv_blocking().is_ok(),
        "an enabled monitor publishes its tick result"
    );
    // The next tick follows the interval the finished sample reported.
    enabled.monitoring.set(false);
    enabled
        .monitor_interval
        .set(std::time::Duration::from_millis(500));
    assert_eq!(
        enabled.request_tick(),
        std::time::Duration::from_millis(500),
        "the configured monitoring interval paces the next tick"
    );
}

#[test]
fn the_event_driven_keyboard_layout_module_keeps_the_tick_idle() {
    use kestrel_core::{CapabilityReport, CapabilityStatus, OverlayConfiguration};
    use kestrel_platform::keyboard_layout::{DetectionEnvironment, KeyboardLayoutDetection};
    use std::{
        io::{Read, Write},
        os::unix::net::{UnixListener, UnixStream},
        thread,
    };

    const INPUTS: &str = r#"[{"type":"keyboard","xkb_layout_names":["English (US)","German"],"xkb_active_layout_index":0,"xkb_active_layout_name":"English (US)"}]"#;

    fn write_frame(stream: &mut UnixStream, kind: u32, payload: &str) {
        stream.write_all(b"i3-ipc").expect("magic");
        stream
            .write_all(&(payload.len() as u32).to_le_bytes())
            .expect("length");
        stream.write_all(&kind.to_le_bytes()).expect("kind");
        stream.write_all(payload.as_bytes()).expect("payload");
    }

    fn read_frame(stream: &mut UnixStream) -> std::io::Result<u32> {
        let mut header = [0u8; 14];
        stream.read_exact(&mut header)?;
        let length = u32::from_le_bytes(header[6..10].try_into().expect("four bytes")) as usize;
        let kind = u32::from_le_bytes(header[10..14].try_into().expect("four bytes"));
        let mut payload = vec![0u8; length];
        stream.read_exact(&mut payload)?;
        Ok(kind)
    }

    let directory = tempfile::TempDir::new().expect("temporary socket directory");
    let socket = directory.path().join("sway.sock");
    let listener = UnixListener::bind(&socket).expect("fake Sway socket");
    let server = thread::spawn(move || {
        // Probe connection: one GET_INPUTS request.
        let (mut probe, _) = listener.accept().expect("probe connects");
        assert_eq!(read_frame(&mut probe).expect("probe request"), 100);
        write_frame(&mut probe, 100, INPUTS);
        drop(probe);
        // Source connection: SUBSCRIBE, GET_INPUTS, then wait until stopped.
        let (mut source, _) = listener.accept().expect("source connects");
        assert_eq!(read_frame(&mut source).expect("subscribe"), 2);
        write_frame(&mut source, 2, r#"{"success":true}"#);
        assert_eq!(read_frame(&mut source).expect("inputs"), 100);
        write_frame(&mut source, 100, INPUTS);
        let mut byte = [0u8; 1];
        let _ = source.read(&mut byte);
    });

    let mut configuration = ApplicationConfiguration::default();
    configuration
        .set_feature_enabled(kestrel::OVERLAY_ID, true)
        .expect("valid feature");
    configuration.overlay = OverlayConfiguration {
        microphone: false,
        recording: false,
        alerts: false,
        volume: false,
        microphone_level: false,
        keyboard_light: false,
        keyboard_layout: true,
        accessories: false,
        keep_awake: false,
        ..OverlayConfiguration::default()
    };
    let detection_socket = socket.clone();
    let mut runtime = kestrel::ApplicationRuntime::new_with_host(
        &configuration,
        kestrel::HostCapabilities {
            status_notifier: CapabilityReport::new(
                kestrel::STATUS_NOTIFIER_ID,
                CapabilityStatus::Unsupported {
                    reason: "not tested".to_owned(),
                },
                "Not tested.",
            ),
            overlay: CapabilityReport::new(
                kestrel::OVERLAY_ID,
                CapabilityStatus::Supported,
                "Test overlay placement.",
            ),
        },
        None,
    )
    .expect("runtime builds");
    runtime.set_keyboard_layout_detection(move || {
        KeyboardLayoutDetection::detect_in(&DetectionEnvironment::from_sway_socket(
            detection_socket.clone(),
        ))
    });
    runtime.start();
    let (refresh_results, _refresh_receiver) = async_channel::unbounded();
    let (controller, _tick_receiver) =
        controller_with_runtime(runtime, &configuration, refresh_results);
    assert!(
        controller
            .current_view_model()
            .overlay
            .keyboard_layout
            .running,
        "the layout source is running"
    );
    assert_eq!(
        controller.request_tick(),
        super::tick::TICK_IDLE_INTERVAL,
        "an event-driven layout module does not keep the tick at the live pace"
    );
    assert!(
        !controller.monitoring.get(),
        "no tick worker is spawned when only the layout module runs"
    );
    drop(controller);
    server.join().expect("fake Sway server exits");
}

#[test]
fn command_runs_render_the_whole_window_and_queries_stay_targeted() {
    let (refresh_results, refresh_receiver) = async_channel::unbounded();
    let (controller, _tick_receiver) =
        controller_for(&ApplicationConfiguration::default(), refresh_results);

    controller.request_command_operation(
        ControllerOperation::CommandBar(kestrel::CommandBarCommand::Run(
            "kestrel:refresh".to_owned(),
        )),
        "kestrel-command-run",
    );
    assert_eq!(
        controller.targeted.get(),
        TargetedPanel::Full,
        "a run can change any feature, so every panel follows it"
    );
    let _ = refresh_receiver
        .recv_blocking()
        .expect("the run publishes a result");
    controller.refreshing.set(false);

    controller.request_command_operation(
        ControllerOperation::CommandBar(kestrel::CommandBarCommand::Query("refresh".to_owned())),
        "kestrel-command-query",
    );
    assert_eq!(
        controller.targeted.get(),
        TargetedPanel::Commands,
        "typing re-renders only the command bar panel"
    );
    let _ = refresh_receiver
        .recv_blocking()
        .expect("the query publishes a result");
    controller.refreshing.set(false);

    // Searches arriving while an operation runs wait for it; none is
    // refused, and only the newest of each kind runs.
    controller.refreshing.set(true);
    for query in ["first", "newest"] {
        controller.request_clipboard_operation(
            ControllerOperation::Clipboard(kestrel::ClipboardCommand::Search(query.to_owned())),
            "kestrel-clipboard-search",
        );
    }
    controller.request_snippet_operation(
        ControllerOperation::Snippets(SnippetsOperation::Command(
            kestrel::SnippetsCommand::Search(String::new()),
        )),
        "kestrel-snippet-search",
    );
    assert!(
        refresh_receiver.is_empty(),
        "a busy worker starts nothing new"
    );
    assert_eq!(
        controller.pending_clipboard_query.borrow().as_deref(),
        Some("newest")
    );
    assert_eq!(
        controller.pending_snippet_query.borrow().as_deref(),
        Some("")
    );

    controller.refreshing.set(false);
    controller.dispatch_pending_searches();
    assert_eq!(controller.targeted.get(), TargetedPanel::Clipboard);
    assert!(
        controller.pending_clipboard_query.borrow().is_none(),
        "the clipboard search started"
    );
    assert_eq!(
        controller.pending_snippet_query.borrow().as_deref(),
        Some(""),
        "the snippet search waits for the clipboard search"
    );
    let _ = refresh_receiver
        .recv_blocking()
        .expect("the parked clipboard search publishes a result");
    controller.refreshing.set(false);
    controller.dispatch_pending_searches();
    assert_eq!(controller.targeted.get(), TargetedPanel::Snippets);
    let _ = refresh_receiver
        .recv_blocking()
        .expect("the parked snippet search publishes a result");
    controller.refreshing.set(false);
}

#[test]
fn a_confirmed_bar_wipe_runs_once_and_a_cancelled_one_runs_nothing() {
    use kestrel_platform::applications::FEATURE_ID as COMMAND_BAR_ID;
    use kestrel_services::command_bar::{
        ConfirmKey, ConfirmationInput, ConfirmationOutcome, ConfirmationState,
    };

    let mut configuration = ApplicationConfiguration::default();
    configuration
        .set_feature_enabled(COMMAND_BAR_ID, true)
        .expect("the command bar feature ID is valid");

    let (refresh_results, refresh_receiver) = async_channel::unbounded();
    let (controller, _tick_receiver) = controller_for(&configuration, refresh_results);
    controller.request_command_operation(
        ControllerOperation::CommandBar(kestrel::CommandBarCommand::Query(
            "wipe clipboard".to_owned(),
        )),
        "kestrel-command-query",
    );
    let Ok((view, _)) = refresh_receiver
        .recv_blocking()
        .expect("the query publishes a result")
    else {
        panic!("the query must succeed")
    };
    controller.refreshing.set(false);
    let result = view
        .command_bar
        .results
        .iter()
        .find(|result| result.id == "kestrel:wipe-clipboard")
        .expect("wipe clipboard is offered");
    let destructive = result
        .destructive
        .clone()
        .expect("wiping clipboard history asks first");
    let usage_before = controller
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .runtime
        .command_ranking()
        .usage("kestrel:wipe-clipboard");

    let mut machine = ConfirmationState::default();
    assert_eq!(
        machine.feed(ConfirmationInput::KeyPressed {
            key: ConfirmKey::Return,
            id: Some(&result.id),
            destructive: Some(&destructive),
        }),
        ConfirmationOutcome::Ask {
            id: result.id.clone(),
            destructive: destructive.clone(),
        }
    );
    assert_eq!(
        machine.feed(ConfirmationInput::KeyPressed {
            key: ConfirmKey::Return,
            id: Some(&result.id),
            destructive: Some(&destructive),
        }),
        ConfirmationOutcome::Ignored,
        "a repeat while Return is held dispatches nothing"
    );
    assert_eq!(
        machine.feed(ConfirmationInput::KeyReleased(ConfirmKey::Return)),
        ConfirmationOutcome::Ignored
    );
    let ConfirmationOutcome::Run(id) = machine.feed(ConfirmationInput::KeyPressed {
        key: ConfirmKey::Return,
        id: Some(&result.id),
        destructive: Some(&destructive),
    }) else {
        panic!("a fresh Return press confirms the wipe");
    };

    controller.request_command_operation(
        ControllerOperation::CommandBar(kestrel::CommandBarCommand::Run(id)),
        "kestrel-command-run",
    );
    let Ok((_view, message)) = refresh_receiver
        .recv_blocking()
        .expect("the run publishes a result")
    else {
        panic!("the confirmed wipe must dispatch")
    };
    controller.refreshing.set(false);
    assert!(
        message.contains("Clipboard history is not running"),
        "the wipe command reached the clipboard service: {message}"
    );
    assert_eq!(
        controller
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runtime
            .command_ranking()
            .usage("kestrel:wipe-clipboard"),
        usage_before + 1,
        "the confirmed wipe dispatches once"
    );

    let (cancel_results, cancel_receiver) = async_channel::unbounded();
    let (cancelled, _cancel_tick) = controller_for(&configuration, cancel_results);
    cancelled.request_command_operation(
        ControllerOperation::CommandBar(kestrel::CommandBarCommand::Query(
            "wipe clipboard".to_owned(),
        )),
        "kestrel-command-query",
    );
    let Ok((view, _)) = cancel_receiver
        .recv_blocking()
        .expect("the query publishes a result")
    else {
        panic!("the query must succeed")
    };
    cancelled.refreshing.set(false);
    let result = view
        .command_bar
        .results
        .iter()
        .find(|result| result.id == "kestrel:wipe-clipboard")
        .expect("wipe clipboard is offered");
    let destructive = result
        .destructive
        .clone()
        .expect("wiping clipboard history asks first");
    let usage_before = cancelled
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .runtime
        .command_ranking()
        .usage("kestrel:wipe-clipboard");

    let mut machine = ConfirmationState::default();
    assert!(matches!(
        machine.feed(ConfirmationInput::Activated {
            id: &result.id,
            destructive: Some(&destructive),
        }),
        ConfirmationOutcome::Ask { .. }
    ));
    assert_eq!(
        machine.feed(ConfirmationInput::CancelClicked),
        ConfirmationOutcome::Cancelled
    );
    assert!(
        cancel_receiver.try_recv().is_err(),
        "cancelling dispatches no operation"
    );
    assert_eq!(
        cancelled
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runtime
            .command_ranking()
            .usage("kestrel:wipe-clipboard"),
        usage_before,
        "the cancelled wipe runs nothing"
    );
}

#[test]
fn every_configurable_feature_opens_a_page_or_the_feature_hub() {
    use kestrel::ApplicationRuntime;
    use kestrel::FocusTarget;
    use kestrel_platform::quick_toggles::ALL_QUICK_TOGGLES;

    let page_targets: [(&str, FocusTarget); 20] = [
        (
            kestrel_platform::system_monitor::FEATURE_ID,
            FocusTarget::Monitoring,
        ),
        (kestrel_platform::audio::FEATURE_ID, FocusTarget::Audio),
        (
            kestrel_platform::audio::MICROPHONE_FEATURE_ID,
            FocusTarget::Audio,
        ),
        (
            kestrel_platform::speed_test::FEATURE_ID,
            FocusTarget::SpeedTest,
        ),
        (kestrel_platform::capture::FEATURE_ID, FocusTarget::Capture),
        (
            kestrel_platform::recording::FEATURE_ID,
            FocusTarget::Capture,
        ),
        (
            kestrel_platform::screen_tools::TEXT_FEATURE_ID,
            FocusTarget::Capture,
        ),
        (
            kestrel_platform::screen_tools::QR_FEATURE_ID,
            FocusTarget::Capture,
        ),
        (
            kestrel_platform::screen_tools::COLOR_FEATURE_ID,
            FocusTarget::Capture,
        ),
        (kestrel_platform::camera::FEATURE_ID, FocusTarget::Camera),
        (
            kestrel_platform::processes::FEATURE_ID,
            FocusTarget::Processes,
        ),
        (
            kestrel_platform::processes::LISTENERS_FEATURE_ID,
            FocusTarget::Processes,
        ),
        (
            kestrel_platform::clipboard::FEATURE_ID,
            FocusTarget::Clipboard,
        ),
        (
            kestrel_platform::applications::FEATURE_ID,
            FocusTarget::Commands,
        ),
        (
            kestrel_platform::snippets::FEATURE_ID,
            FocusTarget::Snippets,
        ),
        (kestrel::SCRATCHPAD_ID, FocusTarget::Scratchpad),
        (
            kestrel_platform::file_actions::FEATURE_ID,
            FocusTarget::Shelf,
        ),
        (
            kestrel_platform::global_shortcuts::FEATURE_ID,
            FocusTarget::Shortcuts,
        ),
        (kestrel::OVERLAY_ID, FocusTarget::Settings),
        (
            kestrel_services::window_switcher::FEATURE_ID,
            FocusTarget::Settings,
        ),
    ];
    let hub_fallbacks: Vec<&str> = ALL_QUICK_TOGGLES
        .into_iter()
        .map(|toggle| toggle.feature_id())
        .chain([kestrel::STATUS_NOTIFIER_ID])
        .collect();

    let runtime = ApplicationRuntime::new(&ApplicationConfiguration::default(), None)
        .expect("built-in features have valid IDs");
    let mut seen = Vec::new();
    for registration in runtime
        .registrations()
        .filter(|registration| registration.feature.configurable)
    {
        let id = registration.feature.id;
        seen.push(id);
        let target = feature_focus_target(id);
        if let Some((_, expected)) = page_targets.iter().find(|(page_id, _)| *page_id == id) {
            assert_eq!(target, *expected, "{id} opens the wrong page");
        } else {
            assert!(
                hub_fallbacks.contains(&id),
                "{id} is neither mapped to a page nor listed as a Feature Hub fallback"
            );
            assert_eq!(
                target,
                FocusTarget::FeatureHub,
                "{id} falls back to the hub"
            );
        }
    }
    assert_eq!(
        seen.len(),
        page_targets.len() + hub_fallbacks.len(),
        "every configurable feature is classified once"
    );
}

#[test]
fn window_switcher_settings_persist_and_update_the_runtime() {
    use kestrel::{SettingsCommand, SwitcherMode, WindowSwitcherSetting};

    let directory = tempfile::TempDir::new().expect("temp dir");
    let path = directory.path().join("config.toml");
    let (refresh_results, _refresh_receiver) = async_channel::unbounded();
    let (controller, _tick_receiver) =
        controller_for(&ApplicationConfiguration::default(), refresh_results);
    let mut state = controller
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    assert_eq!(
        state.runtime.window_switcher_view_model().settings,
        kestrel_core::WindowSwitcherSettings::default()
    );
    for setting in [
        WindowSwitcherSetting::Mode(SwitcherMode::AllWindows),
        WindowSwitcherSetting::IncludeMinimized(false),
        WindowSwitcherSetting::IncludeFullscreen(false),
        WindowSwitcherSetting::ReduceMotion(true),
    ] {
        state
            .run_settings_operation(SettingsCommand::SetWindowSwitcher(setting), Some(&path))
            .expect("setting saves");
    }
    let expected = kestrel_core::WindowSwitcherSettings {
        mode: SwitcherMode::AllWindows,
        include_minimized: false,
        include_fullscreen: false,
        reduce_motion: true,
    };
    assert_eq!(
        state.runtime.window_switcher_view_model().settings,
        expected,
        "the runtime follows the saved settings"
    );
    let keyboard_model = state
        .runtime
        .window_switcher_view_model()
        .capability
        .keyboard_model;
    assert!(keyboard_model.contains("Cycling works while the switcher holds focus"));
    assert!(keyboard_model.contains("Alt+Tab") && keyboard_model.contains("Super+Tab"));
    assert!(keyboard_model.contains("Shortcuts page") && keyboard_model.contains("Copy command"));
    let reloaded = kestrel::load(&path).expect("configuration reloads");
    assert_eq!(reloaded.configuration.window_switcher, expected);
    assert!(reloaded.warnings.is_empty());

    state
        .run_settings_operation(
            SettingsCommand::SetWindowSwitcher(WindowSwitcherSetting::Mode(
                SwitcherMode::Applications,
            )),
            Some(&path),
        )
        .expect("mode changes back");
    assert_eq!(
        kestrel::load(&path)
            .expect("configuration reloads")
            .configuration
            .window_switcher
            .mode,
        SwitcherMode::Applications
    );
}

#[test]
fn the_closed_window_switcher_adds_no_tick_work_and_disabling_clears_its_cache() {
    use kestrel_platform::windows::{WindowHandle, WindowInfo};

    let mut configuration = ApplicationConfiguration::default();
    configuration
        .set_feature_enabled(kestrel_services::window_switcher::FEATURE_ID, true)
        .expect("valid feature ID");
    let windows = vec![WindowInfo {
        handle: WindowHandle(1),
        title: "Editor".to_owned(),
        app_id: Some("org.example.Editor".to_owned()),
        active: true,
        minimized: false,
        fullscreen: false,
        focus_sequence: None,
    }];
    let mut runtime =
        kestrel::ApplicationRuntime::new_with_test_windows_for_tests(&configuration, windows, None)
            .expect("runtime builds");
    runtime.start();
    let (refresh_results, _refresh_receiver) = async_channel::unbounded();
    let (controller, _tick_receiver) =
        controller_with_runtime(runtime, &configuration, refresh_results);

    let (disabled_refresh, _disabled_receiver) = async_channel::unbounded();
    let (disabled_controller, _disabled_tick) =
        controller_for(&ApplicationConfiguration::default(), disabled_refresh);
    let disabled_idle = disabled_controller.request_tick();
    assert_eq!(disabled_idle, super::tick::TICK_IDLE_INTERVAL);
    assert_eq!(
        controller.request_tick(),
        disabled_idle,
        "an enabled but closed window switcher schedules no faster tick than a disabled one"
    );
    assert!(
        !controller.monitoring.get(),
        "a closed window switcher spawns no polling worker"
    );

    {
        let mut state = controller
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.runtime.open_window_switcher().expect("opens");
        state.runtime.cancel_window_switcher();
        let diagnostics = state.runtime.diagnostics_state();
        assert!(
            diagnostics
                .lines()
                .any(|line| line.contains("\twindows.switcher\t")
                    && line.contains("\tprovider=wlr-foreign-toplevel")
                    && line.contains("\tknown_windows=1")),
            "opening remembers the window list while the feature runs: {diagnostics}"
        );
    }
    assert_eq!(
        controller.request_tick(),
        super::tick::TICK_IDLE_INTERVAL,
        "reopening and closing the switcher still schedules no polling"
    );
    assert!(!controller.monitoring.get());

    let mut disabled = configuration.clone();
    disabled
        .set_feature_enabled(kestrel_services::window_switcher::FEATURE_ID, false)
        .expect("valid feature ID");
    {
        let mut state = controller
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state
            .runtime
            .apply_configuration(&disabled)
            .expect("configuration applies");
        let diagnostics = state.runtime.diagnostics_state();
        assert!(
            diagnostics
                .lines()
                .any(|line| line.contains("\twindows.switcher\t")
                    && line.contains("\tprovider=inactive")
                    && line.contains("\tknown_windows=0")),
            "disabling the switcher clears the cached window list and drops the provider: {diagnostics}"
        );
    }
}

#[test]
fn the_desktop_switchers_keys_are_refused_with_a_clear_message() {
    use kestrel::SettingsCommand;

    let directory = tempfile::TempDir::new().expect("temp dir");
    let path = directory.path().join("config.toml");
    let (refresh_results, _refresh_receiver) = async_channel::unbounded();
    let (controller, _tick_receiver) =
        controller_for(&ApplicationConfiguration::default(), refresh_results);
    let mut state = controller
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    for (combination, desktop_shortcut) in [("ALT+Tab", "Alt+Tab"), ("LOGO+Tab", "Super+Tab")] {
        let trigger = kestrel_core::ShortcutTrigger::parse(combination).expect("valid trigger");
        let error = state
            .run_settings_operation(
                SettingsCommand::SetShortcut {
                    command: "windows.switcher".to_owned(),
                    trigger: Some(trigger),
                },
                Some(&path),
            )
            .expect_err("the desktop switcher keeps its keys");
        assert!(error.contains(desktop_shortcut), "{error}");
        assert!(error.contains("desktop's own switcher"), "{error}");
        assert!(
            error.contains("Alt+Tab") && error.contains("Super+Tab"),
            "{error}"
        );
        assert!(error.contains("free combination"), "{error}");
        assert!(
            state
                .configuration
                .shortcuts
                .bindings
                .iter()
                .all(|binding| {
                    binding.command != "windows.switcher"
                        && !binding.trigger.eq_ignore_ascii_case(combination)
                }),
            "nothing was saved"
        );
    }

    let trigger = kestrel_core::ShortcutTrigger::parse("CTRL+ALT+Tab").expect("valid trigger");
    state
        .run_settings_operation(
            SettingsCommand::SetShortcut {
                command: "windows.switcher".to_owned(),
                trigger: Some(trigger),
            },
            Some(&path),
        )
        .expect("a free combination binds");
    assert!(
        state
            .configuration
            .shortcuts
            .bindings
            .iter()
            .any(|binding| binding.command == "windows.switcher")
    );
}
