mod capture_editor;
mod controller;
mod layer_shell;
mod screen_selection;
mod window;

use std::{path::PathBuf, rc::Rc, sync::Arc, thread, time::Duration};

use adw::{glib, prelude::*};
use async_channel::Sender;
use kestrel::appearance::AppearanceStyles;
use kestrel::command_line::{
    CommandGate, CommandLineAction, CommandLineError, Invocation, command_list, parse_arguments,
    take_after_exit, usage,
};
use kestrel::{
    ApplicationCommand, ApplicationRuntime, ConfigurationWarning, LoadedConfiguration,
    MicrophoneCommand, StatusNotifierIntegration, configuration_path, enable as enable_autostart,
    load, save, setup,
};
use kestrel_platform::notifications::{AlertNotifier, DesktopNotifier};

use controller::tick::{TICK_INTERVAL, dispatch_tick_results, schedule_tick};
use controller::{
    ApplicationController, ControllerContext, apply_color_scheme, dispatch_commands,
    dispatch_refresh_results,
};

/// How long a restarted instance waits for the replaced one before starting
/// anyway; the forwarding then just raises the old window.
const AFTER_EXIT_WAIT: Duration = Duration::from_secs(15);

fn load_startup_configuration(
    config_path: Option<PathBuf>,
) -> (LoadedConfiguration, Option<PathBuf>) {
    let Some(path) = config_path else {
        return (LoadedConfiguration::default(), None);
    };
    match load(&path) {
        Ok(loaded) => (loaded, Some(path)),
        Err(error) => {
            let mut loaded = LoadedConfiguration {
                existed: true,
                ..LoadedConfiguration::default()
            };
            loaded.warnings.push(ConfigurationWarning {
                feature_id: "configuration".to_owned(),
                reason: format!(
                    "Configuration could not be loaded: {error}. \
                     Writes are disabled until the file is corrected and Kestrel is restarted."
                ),
            });
            (loaded, None)
        }
    }
}

fn main() -> glib::ExitCode {
    // The restart hand-off names the process it replaces. The flag is
    // internal, stripped before GApplication sees the arguments.
    let mut forwarded = std::env::args_os().skip(1).collect::<Vec<_>>();
    let after_exit = match take_after_exit(&mut forwarded) {
        Ok(pid) => pid,
        Err(error) => {
            eprintln!("kestrel: {error}");
            eprint!("{}", usage());
            return glib::ExitCode::from(CommandLineError::EXIT_STATUS);
        }
    };
    let arguments = std::iter::once(std::env::args_os().next().unwrap_or_default())
        .chain(forwarded.iter().cloned())
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    // Answer help, version, listing, and invalid IDs locally, before touching
    // D-Bus or building the runtime.
    let requested = match parse_arguments(&forwarded) {
        Ok(Invocation::Help) => {
            print!("{}", usage());
            return glib::ExitCode::SUCCESS;
        }
        Ok(Invocation::Version) => {
            println!("kestrel {}", env!("CARGO_PKG_VERSION"));
            return glib::ExitCode::SUCCESS;
        }
        Ok(Invocation::ListCommands) => {
            print!("{}", command_list());
            return glib::ExitCode::SUCCESS;
        }
        Ok(Invocation::UninstallPreview) => {
            return match kestrel::uninstall::preview_text() {
                Ok(text) => {
                    print!("{text}");
                    glib::ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("kestrel: {message}");
                    glib::ExitCode::FAILURE
                }
            };
        }
        Err(error) => {
            eprintln!("kestrel: {error}");
            eprint!("{}", usage());
            return glib::ExitCode::from(CommandLineError::EXIT_STATUS);
        }
        Ok(
            invocation @ (Invocation::Present | Invocation::Run(_) | Invocation::DumpDiagnostics),
        ) => invocation,
    };

    let (mut loaded, config_path) = load_startup_configuration(configuration_path());
    let setup_path = setup::state_path();
    let setup_state = setup::state(setup_path.as_deref());
    let offer_setup =
        config_path.is_some() && setup::should_offer_setup(loaded.existed, setup_state);
    if offer_setup && setup_state == setup::SetupState::Unknown {
        setup::record_offered(setup_path.as_deref());
    }
    let logger = kestrel::logging::install(kestrel::logging::LogPolicy::from_configuration(
        &loaded.configuration.logging,
    ));
    let default_panic = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("panic: {info}");
        default_panic(info);
    }));
    let initial_appearance = loaded.configuration.ui.appearance;
    let appearance_styles = Rc::new(AppearanceStyles::new());
    if let Some(pid) = after_exit {
        // The replaced instance still owns the session bus until it exits, so
        // waiting here makes this launch the primary one. Past the cap the
        // launch continues anyway and the forwarding just raises its window.
        if kestrel_platform::process_exit::wait_for_exit(pid, AFTER_EXIT_WAIT) {
            log::debug!(target: "kestrel.updates", "the previous instance exited");
        } else {
            log::warn!(
                target: "kestrel.updates",
                "the previous instance did not exit in time; starting anyway"
            );
        }
    }
    let application = adw::Application::builder()
        .application_id(kestrel_core::APPLICATION_ID)
        .flags(adw::gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let startup_styles = appearance_styles.clone();
    application.connect_startup(move |_| {
        startup_styles.install();
        apply_color_scheme(initial_appearance);
        startup_styles.apply(initial_appearance);
    });
    if let Err(error) = application.register(None::<&adw::gio::Cancellable>) {
        log::error!("could not register with the session bus: {error}");
        return glib::ExitCode::FAILURE;
    }
    if application.is_remote() {
        // Another instance owns the session: forward this command line to it
        // without building a second runtime or tray icon.
        let exit = application.run_with_args(&arguments);
        if let Invocation::Run(action) = requested {
            if let Some(gate) = action
                .required_feature()
                .and_then(|feature| CommandGate::from_exit_status(exit.get(), feature))
            {
                eprintln!("kestrel: {}: {gate}", action.id());
            }
        }
        return exit;
    }

    // Nothing was running, so a quit has no window to open and no features to start.
    if matches!(requested, Invocation::Run(action) if !action.starts_kestrel()) {
        return glib::ExitCode::SUCCESS;
    }

    // Portals name the calling unit; a terminal or file manager would otherwise
    // be reported. Runs before the runtime and its workers start.
    kestrel_platform::portal_identity::adopt_app_scope(kestrel_core::APPLICATION_ID);

    log::info!("Kestrel {} started", env!("CARGO_PKG_VERSION"));
    for warning in &loaded.warnings {
        if logger.is_some() {
            log::warn!(target: "configuration", "{}: {}", warning.feature_id, warning.reason);
        } else {
            eprintln!("kestrel: {}: {}", warning.feature_id, warning.reason);
        }
    }
    if let Some(logger) = logger {
        let _ = logger.prune(std::time::SystemTime::now());
        glib::timeout_add_seconds_local(60 * 60, move || {
            let _ = logger.prune(std::time::SystemTime::now());
            glib::ControlFlow::Continue
        });
    }

    if loaded.configuration.startup.autostart {
        let result = thread::Builder::new()
            .name("kestrel-startup-autostart".to_owned())
            .spawn(setup_startup_autostart)
            .and_then(|worker| {
                worker
                    .join()
                    .map_err(|_| std::io::Error::other("worker panicked"))
            });
        if let Err(error) = result.and_then(|result| result) {
            loaded.configuration.startup.autostart = false;
            loaded.warnings.push(ConfigurationWarning {
                feature_id: "startup.autostart".to_owned(),
                reason: format!("Autostart could not be enabled at startup and was reset: {error}"),
            });
            if let Some(path) = config_path.as_deref() {
                let _ = save(path, &loaded.configuration);
            }
        }
    }

    let (commands, command_receiver) = async_channel::unbounded();
    // The tray starts only when it is on; otherwise its host is only looked for.
    let tray_on = loaded
        .configuration
        .features
        .get(kestrel::STATUS_NOTIFIER_ID)
        .is_none_or(|feature| feature.enabled);
    let status_notifier = tray_on.then(|| StatusNotifierIntegration::start(commands.clone()));
    let tray_capability = status_notifier.as_ref().map_or_else(
        StatusNotifierIntegration::probe,
        StatusNotifierIntegration::capability,
    );

    let mut runtime = ApplicationRuntime::new_with_host(
        &loaded.configuration,
        kestrel::HostCapabilities {
            status_notifier: tray_capability,
            overlay: layer_shell::overlay_capability(&layer_shell::observed_placement()),
        },
        kestrel::update_state::state_path(),
    )
    .expect("built-in features have valid IDs");
    runtime.set_command_sender(commands.clone());
    runtime.start();
    runtime.enable_power_source_events();
    runtime
        .refresh_capabilities()
        .expect("built-in capability probes are internally consistent");
    runtime.start_whats_new(&loaded.configuration);

    let (refresh_results, refresh_receiver) = async_channel::unbounded();
    let (tick_results, tick_receiver) = async_channel::unbounded();
    let (window_switcher_results, window_switcher_receiver) = async_channel::unbounded();
    let (update_results, update_receiver) = async_channel::unbounded();
    let (update_install_results, update_install_receiver) = async_channel::unbounded();
    let capture_notifier = Arc::new(DesktopNotifier::new());
    let notifier: Arc<dyn AlertNotifier> = capture_notifier.clone();
    let controller = ApplicationController::new(
        runtime,
        loaded.configuration,
        loaded.warnings,
        ControllerContext {
            config_path,
            offer_setup,
            refresh_results,
            tick_results,
            window_switcher_results,
            update_results,
            update_install_results,
            update_install_receiver: update_install_receiver.clone(),
            commands: commands.clone(),
            notifier,
            capture_notifier,
            status_notifier,
            appearance: appearance_styles,
        },
    );
    let mut initial_view_model = controller.current_view_model();
    controller.settle_keep_awake(&mut initial_view_model);
    controller.present_initial_view_model(&initial_view_model);
    let command_line_commands = commands.clone();
    install_command_actions(&application, commands);
    dispatch_commands(&application, &controller, command_receiver);
    dispatch_refresh_results(&controller, refresh_receiver);
    dispatch_tick_results(&controller, tick_receiver);
    controller::window_switcher::dispatch_refresh_results(&controller, window_switcher_receiver);
    controller::updates::dispatch_results(&controller, update_receiver, update_install_receiver);
    schedule_tick(Rc::downgrade(&controller), TICK_INTERVAL);
    controller::updates::schedule_checks(&controller);

    let weak_controller = Rc::downgrade(&controller);
    application.connect_activate(move |application| {
        if let Some(controller) = weak_controller.upgrade() {
            controller.present(application);
        }
    });
    let weak_controller = Rc::downgrade(&controller);
    application.connect_command_line(move |application, command_line| {
        let arguments = command_line.arguments();
        let Ok(invocation) = parse_arguments(arguments.get(1..).unwrap_or_default()) else {
            return glib::ExitCode::from(CommandLineError::EXIT_STATUS);
        };
        let Some(controller) = weak_controller.upgrade() else {
            return glib::ExitCode::FAILURE;
        };
        match invocation {
            Invocation::Present => controller.present(application),
            Invocation::DumpDiagnostics => controller.print_diagnostics(command_line),
            Invocation::Run(action) => {
                // A command that started Kestrel opens the window so the
                // instance stays alive and the result is visible.
                if !command_line.is_remote() {
                    controller.present(application);
                }
                if let Some(gate) = controller.command_gate(action) {
                    // The remote client reports the gate from the exit status.
                    let message = format!("{}: {gate}", action.id());
                    if !command_line.is_remote() {
                        log::warn!("{message}");
                    }
                    if matches!(
                        action,
                        CommandLineAction::OpenCommandBar
                            | CommandLineAction::OpenWindowSwitcher
                            | CommandLineAction::OpenWindowSwitcherAll
                    ) {
                        // The surface opens in its remediation state.
                        let _ = command_line_commands.try_send(action.to_command());
                    } else {
                        controller.show_message(&message);
                    }
                    return glib::ExitCode::from(gate.exit_status());
                }
                let _ = command_line_commands.try_send(action.to_command());
            }
            Invocation::Help | Invocation::Version | Invocation::ListCommands => {}
            Invocation::UninstallPreview => {}
        }
        glib::ExitCode::SUCCESS
    });

    let exit = application.run_with_args(&arguments);
    controller.stop_update_check();
    controller.stop_update_download();
    controller.stop_update_install();
    if let Some(stopping) = controller.stop_tray() {
        let _ = stopping.join();
    }
    exit
}

fn setup_startup_autostart() -> Result<(), std::io::Error> {
    enable_autostart().map_err(|error| std::io::Error::other(error.to_string()))
}

fn install_command_actions(application: &adw::Application, commands: Sender<ApplicationCommand>) {
    add_command_action(
        application,
        "present-window",
        ApplicationCommand::PresentWindow,
        &commands,
    );
    add_command_action(
        application,
        "refresh-capabilities",
        ApplicationCommand::RefreshCapabilities,
        &commands,
    );
    add_command_action(
        application,
        "toggle-microphone-mute",
        ApplicationCommand::Microphone(MicrophoneCommand::ToggleMute),
        &commands,
    );
    application.set_accels_for_action("app.toggle-microphone-mute", &["<Primary><Shift>m"]);
    add_command_action(application, "quit", ApplicationCommand::Quit, &commands);
    application.set_accels_for_action("app.refresh-capabilities", &["<Primary>r"]);
    application.set_accels_for_action("app.quit", &["<Primary>q"]);
}

fn add_command_action(
    application: &adw::Application,
    name: &str,
    command: ApplicationCommand,
    commands: &Sender<ApplicationCommand>,
) {
    let action = adw::gio::SimpleAction::new(name, None);
    let commands = commands.clone();
    action.connect_activate(move |_, _| {
        let _ = commands.try_send(command.clone());
    });
    application.add_action(&action);
}

/// Writes each line to the invoking process's stdout. The GLib printer is
/// variadic, so the format is a literal taking one string argument.
fn print_command_line(command_line: &adw::gio::ApplicationCommandLine, text: &str) {
    for line in text.lines() {
        let Ok(line) = std::ffi::CString::new(line) else {
            continue;
        };
        // SAFETY: `command_line` is alive for the call and `c"%s\n"` takes
        // exactly the string passed next.
        unsafe {
            adw::gio::ffi::g_application_command_line_print(
                command_line.as_ptr().cast(),
                c"%s\n".as_ptr(),
                line.as_ptr(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::load_startup_configuration;
    use crate::controller::persist;
    use kestrel_core::ApplicationConfiguration;

    #[test]
    fn invalid_startup_configuration_disables_persistence() {
        let path = std::env::temp_dir().join(format!(
            "kestrel-invalid-config-{}-{}.toml",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock is after Unix epoch")
                .as_nanos()
        ));
        let original = b"[";
        std::fs::write(&path, original).expect("invalid fixture can be written");

        let (loaded, writable_path) = load_startup_configuration(Some(path.clone()));

        assert!(writable_path.is_none());
        assert!(loaded.warnings.iter().any(|warning| {
            warning.feature_id == "configuration" && warning.reason.contains("Writes are disabled")
        }));
        assert!(
            persist(
                writable_path.as_deref(),
                &ApplicationConfiguration::default()
            )
            .is_err()
        );
        assert_eq!(
            std::fs::read(&path).expect("invalid fixture remains readable"),
            original
        );

        std::fs::remove_file(path).expect("invalid fixture can be removed");
    }
}
