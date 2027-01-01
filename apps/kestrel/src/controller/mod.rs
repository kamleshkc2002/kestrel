//! The GTK controller, one module per feature, mirroring `runtime/`. The shared
//! `ApplicationController` and `ControllerState` live here with presenting,
//! close handling, and command dispatch; `tick.rs` holds the deferred-read tick
//! and its pacing, and `handoff.rs` the paste and snippet-insert handoff. Each
//! feature module adds its commands, operations, and handlers to them in its
//! own `impl` blocks.

pub(crate) mod audio;
pub(crate) mod capture;
pub(crate) mod clipboard;
pub(crate) mod command_bar;
pub(crate) mod desktop_entry;
pub(crate) mod features;
mod handoff;
pub(crate) mod keep_awake;
pub(crate) mod logging;
pub(crate) mod monitor;
pub(crate) mod overlay;
pub(crate) mod processes;
pub(crate) mod quick_panel;
pub(crate) mod recording;
pub(crate) mod scratchpad;
pub(crate) mod screen_tools;
pub(crate) mod settings;
pub(crate) mod shelf;
pub(crate) mod snippets;
pub(crate) mod speed_test;
pub(crate) mod tick;
pub(crate) mod updates;
pub(crate) mod url_cleanup;
pub(crate) mod window_switcher;

#[cfg(test)]
mod tests;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use adw::{glib, prelude::*};
use async_channel::{Receiver, Sender};
use kestrel::appearance::AppearanceStyles;
use kestrel::command_line::{CommandGate, CommandLineAction};
use kestrel::view_model::{ClipboardQuery, CommandBarQuery, SnippetQuery};
use kestrel::{
    AppearancePreference, ApplicationCommand, ApplicationRuntime, ApplicationViewModel,
    ApplicationWindowDecision, CaptureId, ClipboardLifecycle, CloseAction, CommandBarCommand,
    ConfigurationWarning, FeaturesCommand, FocusTarget, MicrophoneCommand, SnippetDraft,
    SnippetMatch, SnippetsCommand, StatusNotifierIntegration, UpdatesCommand,
    WindowSwitcherRefreshOutcome, save,
};
use kestrel_core::{ApplicationConfiguration, FeatureConfigurationSnapshot};
use kestrel_platform::cancellation::CancellationToken;
use kestrel_platform::notifications::{AlertNotifier, DesktopNotifier};
use kestrel_platform::update_install::DownloadedUpdate;

use crate::window::{self, FloatingSurface, ShelfSurface, StatusOverlay, WindowView};

use capture::CaptureOperation;
use handoff::HandoffKind;
use logging::LoggingOperation;
use processes::ProcessesOperation;
use shelf::ShelfOperation;
use snippets::SnippetsOperation;
use tick::{TICK_INTERVAL, TickUpdate};
use updates::{UpdateCheckUpdate, UpdateInstallUpdate, UpdatesOperation};

type RefreshResult = Result<(ApplicationViewModel, String), String>;

/// Toast text after adding entries.
fn added_message(added: usize) -> String {
    let entries = if added == 1 { "entry" } else { "entries" };
    format!("Added {added} shelf {entries}")
}

type SharedState = Arc<Mutex<ControllerState>>;

/// Maximum entries returned per clipboard search.
const CLIPBOARD_SEARCH_LIMIT: usize = 50;
/// Maximum bytes in one clipboard preview.
const CLIPBOARD_PREVIEW_BYTES: usize = 2048;

struct ControllerState {
    runtime: ApplicationRuntime,
    commands: Sender<ApplicationCommand>,
    configuration: ApplicationConfiguration,
    warnings: Vec<ConfigurationWarning>,
    preset_snapshot: Option<FeatureConfigurationSnapshot>,
    clipboard_query: String,
    clipboard_matches: Vec<kestrel_services::clipboard::ClipboardMatch>,
    clipboard_preview: Option<kestrel_services::clipboard::ClipboardPreview>,
    clipboard_fingerprint: Option<ClipboardFingerprint>,
    speed_test_generation: u64,
    shortcut_generation: u64,
    capture_generation: u64,
    last_capture_follow_up: Option<CaptureId>,
    process_query: String,
    process_generation: u64,
    listener_generation: u64,
    screen_tools_generation: u64,
    camera_generation: u64,
    recording_generation: u64,
    keyboard_layout_revision: u64,
    snippet_query: String,
    snippet_matches: Vec<SnippetMatch>,
    snippet_draft: Option<SnippetDraft>,
    snippet_draft_error: Option<kestrel::SnippetDraftError>,
    command_query: String,
    command_results: Vec<kestrel_services::command_bar::CommandResult>,
}

impl ControllerState {
    fn view_model(&self) -> ApplicationViewModel {
        let mut model = self.runtime.view_model_with_panels(
            &self.warnings,
            &self.configuration,
            self.preset_snapshot.is_some(),
            ClipboardQuery {
                query: &self.clipboard_query,
                matches: &self.clipboard_matches,
                preview: self.clipboard_preview.as_ref(),
            },
            SnippetQuery {
                query: &self.snippet_query,
                matches: &self.snippet_matches,
                draft: self.snippet_draft.as_ref(),
                error: self.snippet_draft_error.as_ref(),
            },
            CommandBarQuery {
                query: &self.command_query,
                results: &self.command_results,
            },
        );
        model.processes = self.runtime.processes_view_model(&self.process_query);
        model
    }

    fn refresh_command_results(&mut self) {
        if self.command_query.trim().is_empty() {
            self.command_results.clear();
            return;
        }
        let clock = kestrel_platform::snippets::SystemClock;
        let now = clock.local_time();
        self.command_results = self
            .runtime
            .command_search(&self.command_query.clone(), &now);
    }

    fn run_command_result(&mut self, id: &str, config_path: Option<&Path>) -> String {
        use kestrel_services::command_bar::CommandAction;
        // Reject stale results before acting.
        if !self.runtime.command_bar_running() {
            return "The command bar is not running; enable commands.bar in the Feature Hub"
                .to_owned();
        }
        let Some(result) = self
            .command_results
            .iter()
            .find(|result| result.item.id == id)
            .cloned()
        else {
            return format!("No command result with id \"{id}\"");
        };

        let outcome = match &result.item.action {
            CommandAction::InsertText(text) => match self.runtime.copy_to_clipboard(text) {
                Ok(()) => format!("Copied \"{}\" to the clipboard", result.item.title),
                Err(error) => format!("The value was not copied: {error}"),
            },
            CommandAction::RunScript { index } => match self.runtime.run_command_script(*index) {
                Ok(outcome) => {
                    let mut message = format!(
                        "{} finished with {:?} in {:?}",
                        outcome.name, outcome.exit_code, outcome.duration
                    );
                    if outcome.stdout_truncated || outcome.stderr_truncated {
                        message.push_str(" (output truncated to the configured bound)");
                    }
                    message
                }
                Err(error) => format!("Script failed: {error}"),
            },
            CommandAction::OpenApplication { index } => {
                match self.runtime.launch_command_application(*index) {
                    Ok(ApplicationWindowDecision::Hide(_)) => format!("Hid {}", result.item.title),
                    Ok(ApplicationWindowDecision::Restore(_)) => {
                        format!("Brought {} to the front", result.item.title)
                    }
                    Ok(ApplicationWindowDecision::Launch) => {
                        format!("Opened {}", result.item.title)
                    }
                    Err(error) => format!("{}: {error}", result.item.title),
                }
            }
            CommandAction::OpenApplicationAction { index, action_id } => {
                match self
                    .runtime
                    .launch_command_application_action(*index, action_id)
                {
                    Ok(()) => format!("Ran {}", result.item.title),
                    Err(error) => format!("The application action was not run: {error}"),
                }
            }
            CommandAction::ActivateWindow(handle) => {
                match self.runtime.activate_command_window(*handle) {
                    Ok(()) => "Window activated".to_owned(),
                    Err(error) => format!("The window was not activated: {error}"),
                }
            }
            CommandAction::CopyClipboardEntry { item_id } => {
                match self.runtime.execute_clipboard_command(
                    kestrel_services::clipboard::ClipboardCommand::CopyItem {
                        item_id: *item_id,
                        plain_text: true,
                    },
                ) {
                    Some(Ok(_)) => format!("Copied clipboard entry {item_id}"),
                    Some(Err(error)) => format!("Clipboard entry was not copied: {error}"),
                    None => "Clipboard history is not running".to_owned(),
                }
            }
            CommandAction::OpenFeature { feature_id } => {
                let queued = self
                    .commands
                    .try_send(ApplicationCommand::Focus(feature_focus_target(feature_id)))
                    .is_ok();
                if queued {
                    String::new()
                } else {
                    "The window could not be opened".to_owned()
                }
            }
            CommandAction::SetFeatureEnabled {
                feature_id,
                enabled,
            } => self
                .run_features_operation(
                    FeaturesCommand::SetFeatureEnabled {
                        feature_id: feature_id.clone(),
                        enabled: *enabled,
                    },
                    config_path,
                )
                .unwrap_or_else(|message| message),
            CommandAction::SetOutputPort { output_id, port } => {
                self.execute_audio(kestrel::AudioCommand::SetOutputPort {
                    output_id: *output_id,
                    port: port.clone(),
                })
            }
            CommandAction::OpenFile(path) => {
                match self
                    .runtime
                    .open_command_target(&path.display().to_string())
                {
                    Ok(()) => format!("Opened {}", path.display()),
                    Err(error) => format!("The file was not opened: {error}"),
                }
            }
            CommandAction::OpenUrl(url) => match self.runtime.open_command_target(url) {
                Ok(()) => format!("Opened {url}"),
                Err(error) => format!("The link was not opened: {error}"),
            },
            CommandAction::Kestrel(action) => match self.run_kestrel_command(action, config_path) {
                Some(message) => message,
                None => format!("No action named \"{action}\""),
            },
        };

        if !matches!(
            result.item.source,
            kestrel_services::command_bar::CommandSource::Window
                | kestrel_services::command_bar::CommandSource::Clipboard
        ) {
            let _ = self.runtime.record_command_use(id);
        }
        self.refresh_command_results();
        outcome
    }

    fn run_kestrel_command(&mut self, action: &str, config_path: Option<&Path>) -> Option<String> {
        if let Some(name) = action.strip_prefix("insert_snippet:") {
            return Some(self.start_snippet_insert(name));
        }

        if let Some(feature_id) = action.strip_prefix("toggle:") {
            let toggle = kestrel_platform::quick_toggles::ALL_QUICK_TOGGLES
                .into_iter()
                .find(|toggle| toggle.feature_id() == feature_id);
            return Some(match toggle {
                Some(toggle) => self.execute_message(
                    ControllerOperation::Features(FeaturesCommand::FlipQuickToggle(toggle)),
                    config_path,
                ),
                None => format!("No action named \"{action}\""),
            });
        }

        if let Ok(command) = CommandLineAction::parse(action) {
            if let Some(operation) = inline_command_operation(command) {
                return Some(self.execute_message(operation, config_path));
            }
            if command == CommandLineAction::CaptureEditLast {
                let present = self
                    .commands
                    .try_send(ApplicationCommand::PresentWindow)
                    .is_ok();
                let edit = self.commands.try_send(command.to_command()).is_ok();
                return Some(if present && edit {
                    "capture.edit-last queued".to_owned()
                } else {
                    "capture.edit-last could not be queued".to_owned()
                });
            }
            let queued = self.commands.try_send(command.to_command()).is_ok();
            return Some(if queued {
                format!("{action} queued")
            } else {
                format!("{action} could not be queued")
            });
        }

        let operation = match action {
            "open_window" => {
                let queued = self
                    .commands
                    .try_send(ApplicationCommand::PresentWindow)
                    .is_ok();
                return Some(if queued {
                    format!("{action} queued")
                } else {
                    format!("{action} could not be queued")
                });
            }
            "refresh" => ControllerOperation::Refresh,
            "preset_essentials" => ControllerOperation::Features(FeaturesCommand::ApplyPreset(
                kestrel::FeaturePreset::Essentials,
            )),
            "preset_balanced" => ControllerOperation::Features(FeaturesCommand::ApplyPreset(
                kestrel::FeaturePreset::Balanced,
            )),
            "preset_everything" => ControllerOperation::Features(FeaturesCommand::ApplyPreset(
                kestrel::FeaturePreset::Everything,
            )),
            "undo_preset" => ControllerOperation::Features(FeaturesCommand::UndoPreset),
            "wipe_clipboard" => ControllerOperation::Clipboard(kestrel::ClipboardCommand::History(
                kestrel::ClipboardServiceCommand::Wipe,
            )),
            "clear_selection" => {
                ControllerOperation::Clipboard(kestrel::ClipboardCommand::History(
                    kestrel::ClipboardServiceCommand::ClearSelection,
                ))
            }
            "reset_ranking" => ControllerOperation::CommandBar(CommandBarCommand::ResetRanking),
            "microphone_toggle" => ControllerOperation::Microphone(MicrophoneCommand::ToggleMute),
            "speed_test" => ControllerOperation::SpeedTest(kestrel::SpeedTestCommand::Start),
            "clean_link" => ControllerOperation::UrlCleanup(kestrel::UrlCleanupCommand::CleanLink),
            "update.get" | "update.cancel" | "update.install" => {
                let command = match action {
                    "update.get" => ApplicationCommand::Updates(UpdatesCommand::Download),
                    "update.cancel" => ApplicationCommand::Updates(UpdatesCommand::CancelDownload),
                    _ => ApplicationCommand::Updates(UpdatesCommand::InstallAndRestart),
                };
                let queued = self.commands.try_send(command).is_ok();
                return Some(if queued {
                    format!("{action} queued")
                } else {
                    format!("{action} could not be queued")
                });
            }
            _ => return None,
        };

        Some(self.execute_message(operation, config_path))
    }

    /// Runs one worker operation in place and returns its message or error.
    fn execute_message(
        &mut self,
        operation: ControllerOperation,
        config_path: Option<&Path>,
    ) -> String {
        match self.execute(operation, config_path) {
            Ok(message) | Err(message) => message,
        }
    }
}

/// Command line actions the worker runs in place; the rest need the GTK thread.
fn inline_command_operation(action: CommandLineAction) -> Option<ControllerOperation> {
    Some(match action {
        CommandLineAction::RefreshCapabilities => ControllerOperation::Refresh,
        CommandLineAction::NextOutput => {
            ControllerOperation::Audio(kestrel::AudioCommand::CycleOutput {
                direction: kestrel::AudioCycleDirection::Next,
            })
        }
        CommandLineAction::PreviousOutput => {
            ControllerOperation::Audio(kestrel::AudioCommand::CycleOutput {
                direction: kestrel::AudioCycleDirection::Previous,
            })
        }
        CommandLineAction::NextOutputPort => {
            ControllerOperation::Audio(kestrel::AudioCommand::CycleOutputPort)
        }
        CommandLineAction::ToggleMicrophoneMute => {
            ControllerOperation::Microphone(MicrophoneCommand::ToggleMute)
        }
        CommandLineAction::MuteMicrophone => {
            ControllerOperation::Microphone(MicrophoneCommand::SetMuted(true))
        }
        CommandLineAction::UnmuteMicrophone => {
            ControllerOperation::Microphone(MicrophoneCommand::SetMuted(false))
        }
        CommandLineAction::StartSpeedTest => {
            ControllerOperation::SpeedTest(kestrel::SpeedTestCommand::Start)
        }
        CommandLineAction::CancelSpeedTest => {
            ControllerOperation::SpeedTest(kestrel::SpeedTestCommand::Cancel)
        }
        CommandLineAction::CaptureScreenshot => {
            ControllerOperation::Capture(CaptureOperation::Begin(None))
        }
        CommandLineAction::CaptureScreen => ControllerOperation::Capture(CaptureOperation::Begin(
            Some(kestrel::CaptureMode::Screen),
        )),
        CommandLineAction::WipeClipboard => ControllerOperation::Clipboard(
            kestrel::ClipboardCommand::History(kestrel::ClipboardServiceCommand::Wipe),
        ),
        CommandLineAction::ClearClipboardSelection => ControllerOperation::Clipboard(
            kestrel::ClipboardCommand::History(kestrel::ClipboardServiceCommand::ClearSelection),
        ),
        CommandLineAction::AddDesktopEntry => {
            ControllerOperation::DesktopEntry(kestrel::DesktopEntryCommand::Add)
        }
        CommandLineAction::RemoveDesktopEntry => {
            ControllerOperation::DesktopEntry(kestrel::DesktopEntryCommand::Remove)
        }
        CommandLineAction::ApplyPreset(preset) => {
            ControllerOperation::Features(FeaturesCommand::ApplyPreset(preset))
        }
        CommandLineAction::UndoPreset => ControllerOperation::Features(FeaturesCommand::UndoPreset),
        CommandLineAction::QuickToggle(id) => {
            ControllerOperation::Features(FeaturesCommand::FlipQuickToggle(id))
        }
        CommandLineAction::StartKeepAwake(duration) => {
            ControllerOperation::KeepAwake(kestrel::KeepAwakeCommand::Start(duration))
        }
        CommandLineAction::StopKeepAwake => {
            ControllerOperation::KeepAwake(kestrel::KeepAwakeCommand::Stop)
        }
        CommandLineAction::ShelfClear => ControllerOperation::Shelf(ShelfOperation::Clear {
            include_pinned: false,
        }),
        CommandLineAction::ShelfAddClipboard => {
            ControllerOperation::Shelf(ShelfOperation::AddClipboard)
        }
        CommandLineAction::ShowWindow
        | CommandLineAction::OpenCommandBar
        | CommandLineAction::OpenQuickPanel
        | CommandLineAction::OpenWindowSwitcher
        | CommandLineAction::OpenWindowSwitcherAll
        | CommandLineAction::QuickPaste
        | CommandLineAction::ScratchpadOpen
        | CommandLineAction::ShelfOpen
        | CommandLineAction::ShelfPage
        | CommandLineAction::ProcessesOpen
        | CommandLineAction::Quit
        | CommandLineAction::CaptureEditLast
        | CommandLineAction::ScreenTool(_)
        | CommandLineAction::RecordingStart
        | CommandLineAction::RecordingStop => return None,
    })
}

/// The page and section that hosts a configurable feature.
fn feature_focus_target(feature_id: &str) -> FocusTarget {
    match feature_id {
        kestrel_platform::system_monitor::FEATURE_ID => FocusTarget::Monitoring,
        kestrel_platform::audio::FEATURE_ID | kestrel_platform::audio::MICROPHONE_FEATURE_ID => {
            FocusTarget::Audio
        }
        kestrel_platform::speed_test::FEATURE_ID => FocusTarget::SpeedTest,
        kestrel_platform::capture::FEATURE_ID
        | kestrel_platform::recording::FEATURE_ID
        | kestrel_platform::screen_tools::TEXT_FEATURE_ID
        | kestrel_platform::screen_tools::QR_FEATURE_ID
        | kestrel_platform::screen_tools::COLOR_FEATURE_ID => FocusTarget::Capture,
        kestrel_platform::camera::FEATURE_ID => FocusTarget::Camera,
        kestrel_platform::processes::FEATURE_ID
        | kestrel_platform::processes::LISTENERS_FEATURE_ID => FocusTarget::Processes,
        kestrel_platform::clipboard::FEATURE_ID => FocusTarget::Clipboard,
        kestrel_platform::applications::FEATURE_ID => FocusTarget::Commands,
        kestrel_platform::snippets::FEATURE_ID => FocusTarget::Snippets,
        kestrel::SCRATCHPAD_ID => FocusTarget::Scratchpad,
        kestrel_platform::file_actions::FEATURE_ID => FocusTarget::Shelf,
        kestrel_platform::global_shortcuts::FEATURE_ID => FocusTarget::Shortcuts,
        kestrel::OVERLAY_ID | kestrel::WINDOW_SWITCHER_ID => FocusTarget::Settings,
        _ => FocusTarget::FeatureHub,
    }
}

/// Samples state and notifies while the controller lock is released.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum TargetedPanel {
    #[default]
    Full,
    Clipboard,
    Snippets,
    Commands,
    /// Address requests keep the monitoring scroll position.
    Monitor,
    /// Keeps mute updates from resetting scroll.
    Microphone,
    /// Mixer and microphone panels after preference edits.
    Audio,
    SpeedTest,
    Capture,
    Processes,
    Scratchpad,
    /// The update surfaces only, while a download reports progress.
    Updates,
}

/// Fingerprinting avoids rebuilding presentation on every worker poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClipboardFingerprint {
    lifecycle: ClipboardLifecycle,
    items: usize,
    total_bytes: usize,
    pinned: usize,
    rejected: u64,
    filtered: u64,
    clears: u64,
    wipes: u64,
    has_error: bool,
    paste: Option<u8>,
    skipped_temporary: u64,
    pin_store: kestrel_services::clipboard::PinStoreState,
    saved_pins: usize,
    saved_bytes: usize,
    pin_saves: u64,
}

impl ClipboardFingerprint {
    fn of(snapshot: &kestrel_services::clipboard::ClipboardSnapshot) -> Self {
        Self {
            lifecycle: snapshot.lifecycle,
            items: snapshot.items.len(),
            total_bytes: snapshot.total_bytes,
            pinned: snapshot.pinned_items,
            rejected: snapshot.rejected_oversize_items,
            filtered: snapshot.filtered_sensitive_items,
            clears: snapshot.selection_clears,
            wipes: snapshot.wipe_count,
            has_error: snapshot.last_error.is_some(),
            paste: snapshot.paste.as_ref().map(|stage| stage.code()),
            skipped_temporary: snapshot.skipped_temporary_writes,
            pin_store: snapshot.pin_store.state,
            saved_pins: snapshot.pin_store.saved_count,
            saved_bytes: snapshot.pin_store.saved_bytes,
            pin_saves: snapshot.items.iter().fold(0u64, |fingerprint, item| {
                fingerprint
                    .wrapping_mul(31)
                    .wrapping_add(item.pin_save as u8 as u64)
            }),
        }
    }
}

pub(crate) enum ControllerOperation {
    Refresh,
    Features(FeaturesCommand),
    KeepAwake(kestrel::KeepAwakeCommand),
    Settings(kestrel::SettingsCommand),
    Updates(UpdatesOperation),
    DesktopEntry(kestrel::DesktopEntryCommand),
    Monitor(kestrel::MonitorCommand),
    Audio(kestrel::AudioCommand),
    Microphone(MicrophoneCommand),
    SpeedTest(kestrel::SpeedTestCommand),
    Capture(CaptureOperation),
    AudioSettings(kestrel::AudioSettingsCommand),
    Clipboard(kestrel::ClipboardCommand),
    Logging(LoggingOperation),
    Overlay(kestrel::OverlayCommand),
    ScreenToolsSetting(kestrel::ScreenToolsSetting),
    SetRecordingSetting(kestrel::RecordingSetting),
    Processes(ProcessesOperation),
    UrlCleanup(kestrel::UrlCleanupCommand),
    Snippets(SnippetsOperation),
    CommandBar(CommandBarCommand),
    QuickPanel(kestrel::QuickPanelCommand),

    Scratchpad(kestrel::ScratchpadCommand),
    Shelf(ShelfOperation),
}

/// What a close request does; quitting ends the application, not only the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseOutcome {
    Ask,
    Ignore,
    Minimize,
    QuitApplication,
}

fn close_outcome(action: CloseAction, dialog_open: bool) -> CloseOutcome {
    match (action, dialog_open) {
        (CloseAction::Ask, true) => CloseOutcome::Ignore,
        (CloseAction::Ask, false) => CloseOutcome::Ask,
        (CloseAction::Minimize, _) => CloseOutcome::Minimize,
        (CloseAction::Quit, _) => CloseOutcome::QuitApplication,
    }
}

/// What happens once the close dialog's save finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterCloseSave {
    Quit,
}

/// The close dialog's choice, waiting for the running operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParkedCloseSave {
    action: CloseAction,
    after: Option<AfterCloseSave>,
}

/// What a finished operation does with the close dialog's save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseSaveStep {
    Start(ParkedCloseSave),
    Park(ParkedCloseSave),
    Idle,
}

fn close_save_step(busy: bool, parked: Option<ParkedCloseSave>) -> CloseSaveStep {
    match parked {
        Some(parked) if busy => CloseSaveStep::Park(parked),
        Some(parked) => CloseSaveStep::Start(parked),
        None => CloseSaveStep::Idle,
    }
}

pub(crate) struct ControllerContext {
    pub(crate) config_path: Option<PathBuf>,
    /// First launch: setup waits for the window to be presented.
    pub(crate) offer_setup: bool,
    pub(crate) refresh_results: Sender<RefreshResult>,
    pub(crate) tick_results: Sender<TickUpdate>,
    /// Background window-switcher provider reads return to this thread.
    pub(crate) window_switcher_results: Sender<WindowSwitcherRefreshOutcome>,
    pub(crate) update_results: Sender<UpdateCheckUpdate>,
    pub(crate) update_install_results: Sender<UpdateInstallUpdate>,
    pub(crate) update_install_receiver: Receiver<UpdateInstallUpdate>,
    pub(crate) commands: Sender<ApplicationCommand>,
    pub(crate) notifier: Arc<dyn AlertNotifier>,
    pub(crate) capture_notifier: Arc<DesktopNotifier>,
    pub(crate) status_notifier: Option<StatusNotifierIntegration>,
    pub(crate) appearance: Rc<AppearanceStyles>,
}

pub(crate) struct ApplicationController {
    state: SharedState,
    config_path: Option<PathBuf>,
    /// A close-request dialog is showing; another request waits.
    close_dialog_open: Cell<bool>,
    /// The close dialog's choice waits for the running operation.
    pending_close_save: Cell<Option<ParkedCloseSave>>,
    /// What follows the close save's result; cleared when consumed.
    pending_after_close_save: Cell<Option<AfterCloseSave>>,
    /// First launch: setup opens once the window is first presented.
    setup_pending: Cell<bool>,
    window: RefCell<Option<WindowView>>,
    floating: RefCell<Option<FloatingSurface>>,
    /// The floating shelf, open independently of the main window.
    shelf_float: RefCell<Option<ShelfSurface>>,
    /// Works with or without the main window.
    overlay: StatusOverlay,
    refreshing: Cell<bool>,
    targeted: Cell<TargetedPanel>,
    /// A paste waits for the window to hide and the modifiers to clear.
    paste_pending: Cell<bool>,
    /// One insertion observer runs at a time.
    snippet_insert_observing: Cell<bool>,
    /// Set after construction so paste polling can keep the controller alive.
    self_ref: RefCell<Weak<ApplicationController>>,
    monitoring: Cell<bool>,
    /// Mirrors registration state; disabled features spawn no tick workers.
    monitor_running: Cell<bool>,
    /// The configured monitoring interval; the tick runs no faster than it.
    monitor_interval: Cell<Duration>,
    clipboard_running: Cell<bool>,
    microphone_running: Cell<bool>,
    audio_mixer_running: Cell<bool>,
    speed_test_running: Cell<bool>,
    shortcuts_running: Cell<bool>,
    capture_running: Cell<bool>,
    processes_running: Cell<bool>,
    listeners_running: Cell<bool>,
    screen_tools_running: Cell<bool>,
    camera_running: Cell<bool>,
    recording_running: Cell<bool>,
    /// The status overlay runs; its modules then poll for control feedback.
    overlay_running: Cell<bool>,
    overlay_modules: Cell<kestrel_core::OverlayConfiguration>,
    keyboard_light_running: Cell<bool>,
    /// The keep-awake feature runs.
    keep_awake_running: Cell<bool>,
    /// A timed keep-awake session is counting down.
    keep_awake_timed: Cell<bool>,
    /// The newest keep-awake state applied; older ones are dropped.
    last_keep_awake_stamp: Cell<Option<kestrel::KeepAwakeStamp>>,
    /// The keep-awake row behind that stamp, restored into an older refresh.
    last_keep_awake: RefCell<Option<kestrel::QuickToggleViewModel>>,
    /// A selection view is open; at most one at a time.
    selection_open: Cell<bool>,
    /// A frame waits for a selection view.
    selection_pending: Cell<Option<kestrel::ScreenTool>>,
    /// The recording area view is open.
    recording_area_open: Cell<bool>,
    listener_last_refresh: Cell<Instant>,
    monitor_started_at: Instant,
    /// Bounds audio backend polling to its interval.
    audio_last_refresh: Cell<Instant>,
    /// Bounds the keyboard light poll to the feedback interval.
    keyboard_light_last_refresh: Cell<Instant>,
    /// Bounds the keep-awake countdown and expiry check to its interval.
    keep_awake_last_refresh: Cell<Instant>,
    /// Bounds the System audio application poll to its interval.
    recording_apps_last_refresh: Cell<Instant>,
    /// Keeps only the newest query received while a worker is busy.
    pending_command_query: RefCell<Option<String>>,
    /// The newest clipboard search received while a worker is busy.
    pending_clipboard_query: RefCell<Option<String>>,
    /// The newest snippet search received while a worker is busy.
    pending_snippet_query: RefCell<Option<String>>,
    notifier: Arc<dyn AlertNotifier>,
    capture_notifier: Arc<DesktopNotifier>,
    notification_captures: RefCell<HashMap<u32, CaptureId>>,
    /// The tray entry while the tray feature runs; started and stopped with it.
    status_notifier: RefCell<Option<StatusNotifierIntegration>>,
    /// Owns the user style sheet provider and its directory monitors.
    appearance: Rc<AppearanceStyles>,
    tray: RefCell<Option<kestrel::TrayReadoutSink>>,
    /// Pushes the keep-awake submenu to the same tray.
    tray_keep_awake: RefCell<Option<kestrel::TrayKeepAwakeSink>>,
    /// Pushes the update item to the same tray.
    tray_update: RefCell<Option<kestrel::TrayUpdateSink>>,
    /// Pushes the Shelf item to the same tray.
    tray_shelf: RefCell<Option<kestrel::TrayShelfSink>>,
    /// Pushes the window switcher items to the same tray.
    tray_switcher: RefCell<Option<kestrel::TraySwitcherSink>>,
    /// Pushes the recording stop item and tooltip to the same tray.
    tray_recording: RefCell<Option<kestrel::TrayRecordingSink>>,
    /// One update check runs at a time; its result returns to this thread.
    update_checking: Cell<bool>,
    /// The running check, cancelled and joined outside the state lock on
    /// shutdown; cleared when its result is delivered.
    update_worker: RefCell<Option<(CancellationToken, thread::JoinHandle<()>)>>,
    /// The running download-and-verify worker, cancelled and joined the same
    /// way.
    update_download_worker: RefCell<Option<(CancellationToken, thread::JoinHandle<()>)>>,
    /// The verified download waiting for an explicit install command.
    downloaded_update: RefCell<Option<DownloadedUpdate>>,
    /// The running install or rollback worker.
    update_install_worker: RefCell<Option<thread::JoinHandle<()>>>,
    /// Bounds update-surface repaints while a download reports progress.
    update_progress_refresh_scheduled: Cell<bool>,
    update_progress_refreshed_at: Cell<Option<Instant>>,
    update_results: Sender<UpdateCheckUpdate>,
    update_install_results: Sender<UpdateInstallUpdate>,
    /// Kept to drain a completion queued while the app was quitting.
    update_install_receiver: Receiver<UpdateInstallUpdate>,
    /// The latest XDG activation token from a tray host, used once.
    activation_token: RefCell<Option<String>>,
    refresh_results: Sender<RefreshResult>,
    tick_results: Sender<TickUpdate>,
    window_switcher_results: Sender<WindowSwitcherRefreshOutcome>,
    commands: Sender<ApplicationCommand>,
}
impl ApplicationController {
    pub(crate) fn new(
        runtime: ApplicationRuntime,
        configuration: ApplicationConfiguration,
        warnings: Vec<ConfigurationWarning>,
        context: ControllerContext,
    ) -> Rc<Self> {
        let ControllerContext {
            config_path,
            offer_setup,
            refresh_results,
            tick_results,
            window_switcher_results,
            update_results,
            update_install_results,
            update_install_receiver,
            commands,
            notifier,
            capture_notifier,
            status_notifier,
            appearance,
        } = context;
        let monitor_running = runtime.monitor_is_running();
        let clipboard_running = runtime.clipboard_is_running();
        let microphone_running = runtime.microphone_is_running();
        let audio_mixer_running = runtime.audio_mixer_is_running();
        let speed_test_running = runtime.speed_test_is_running();
        let shortcuts_running = runtime.global_shortcuts_is_running();
        let processes_running = runtime.processes_is_running();
        let listeners_running = runtime.listeners_is_running();
        let capture_running = runtime.capture_is_running();
        let screen_tools_running = kestrel::ALL_SCREEN_TOOLS
            .into_iter()
            .any(|tool| runtime.screen_tool_is_running(tool));
        let camera_running = runtime.camera_is_running();
        let recording_running = runtime.recording_is_running();
        let overlay_running = runtime.registrations().any(|registration| {
            registration.feature.id == kestrel::OVERLAY_ID && registration.running
        });
        let keyboard_light_running = runtime.registrations().any(|registration| {
            registration.feature.id == kestrel::QuickToggleId::KeyboardLight.feature_id()
                && registration.running
        });
        let keep_awake_running = runtime.registrations().any(|registration| {
            registration.feature.id == kestrel::QuickToggleId::KeepAwake.feature_id()
                && registration.running
        });
        let keep_awake_timed = runtime.keep_awake_is_timed();
        let overlay_modules = configuration.overlay;
        let state_commands = commands.clone();
        let controller = Rc::new(Self {
            state: Arc::new(Mutex::new(ControllerState {
                runtime,
                commands: state_commands,
                configuration,
                warnings,
                preset_snapshot: None,
                clipboard_query: String::new(),
                clipboard_matches: Vec::new(),
                clipboard_preview: None,
                clipboard_fingerprint: None,
                speed_test_generation: 0,
                shortcut_generation: 0,
                capture_generation: 0,
                last_capture_follow_up: None,
                process_query: String::new(),
                process_generation: 0,
                listener_generation: 0,
                screen_tools_generation: 0,
                camera_generation: 0,
                recording_generation: 0,
                keyboard_layout_revision: 0,
                snippet_query: String::new(),
                snippet_matches: Vec::new(),
                snippet_draft: None,
                snippet_draft_error: None,
                command_query: String::new(),
                command_results: Vec::new(),
            })),
            config_path,
            close_dialog_open: Cell::new(false),
            pending_close_save: Cell::new(None),
            pending_after_close_save: Cell::new(None),
            setup_pending: Cell::new(offer_setup),
            window: RefCell::new(None),
            floating: RefCell::new(None),
            shelf_float: RefCell::new(None),
            overlay: StatusOverlay::new(commands.clone()),
            refreshing: Cell::new(false),
            targeted: Cell::new(TargetedPanel::Full),
            paste_pending: Cell::new(false),
            snippet_insert_observing: Cell::new(false),
            self_ref: RefCell::new(Weak::new()),
            monitoring: Cell::new(false),
            monitor_running: Cell::new(monitor_running),
            monitor_interval: Cell::new(TICK_INTERVAL),
            clipboard_running: Cell::new(clipboard_running),
            microphone_running: Cell::new(microphone_running),
            audio_mixer_running: Cell::new(audio_mixer_running),
            speed_test_running: Cell::new(speed_test_running),
            shortcuts_running: Cell::new(shortcuts_running),
            capture_running: Cell::new(capture_running),
            processes_running: Cell::new(processes_running),
            listeners_running: Cell::new(listeners_running),
            screen_tools_running: Cell::new(screen_tools_running),
            camera_running: Cell::new(camera_running),
            recording_running: Cell::new(recording_running),
            overlay_running: Cell::new(overlay_running),
            overlay_modules: Cell::new(overlay_modules),
            keyboard_light_running: Cell::new(keyboard_light_running),
            keep_awake_running: Cell::new(keep_awake_running),
            keep_awake_timed: Cell::new(keep_awake_timed),
            last_keep_awake_stamp: Cell::new(None),
            last_keep_awake: RefCell::new(None),
            selection_open: Cell::new(false),
            selection_pending: Cell::new(None),
            recording_area_open: Cell::new(false),
            listener_last_refresh: Cell::new(Instant::now()),
            monitor_started_at: Instant::now(),
            audio_last_refresh: Cell::new(Instant::now()),
            keyboard_light_last_refresh: Cell::new(Instant::now()),
            keep_awake_last_refresh: Cell::new(Instant::now()),
            recording_apps_last_refresh: Cell::new(Instant::now()),
            pending_command_query: RefCell::new(None),
            pending_clipboard_query: RefCell::new(None),
            pending_snippet_query: RefCell::new(None),
            notifier,
            capture_notifier,
            notification_captures: RefCell::new(HashMap::new()),
            tray: RefCell::new(
                status_notifier
                    .as_ref()
                    .and_then(StatusNotifierIntegration::readout_sink),
            ),
            tray_keep_awake: RefCell::new(
                status_notifier
                    .as_ref()
                    .and_then(StatusNotifierIntegration::keep_awake_sink),
            ),
            tray_update: RefCell::new(
                status_notifier
                    .as_ref()
                    .and_then(StatusNotifierIntegration::update_sink),
            ),
            tray_shelf: RefCell::new(
                status_notifier
                    .as_ref()
                    .and_then(StatusNotifierIntegration::shelf_sink),
            ),
            tray_switcher: RefCell::new(
                status_notifier
                    .as_ref()
                    .and_then(StatusNotifierIntegration::switcher_sink),
            ),
            tray_recording: RefCell::new(
                status_notifier
                    .as_ref()
                    .and_then(StatusNotifierIntegration::recording_sink),
            ),
            update_checking: Cell::new(false),
            update_worker: RefCell::new(None),
            update_download_worker: RefCell::new(None),
            downloaded_update: RefCell::new(None),
            update_install_worker: RefCell::new(None),
            update_progress_refresh_scheduled: Cell::new(false),
            update_progress_refreshed_at: Cell::new(None),
            update_results,
            update_install_results,
            update_install_receiver,
            status_notifier: RefCell::new(status_notifier),
            appearance,
            activation_token: RefCell::new(None),
            refresh_results,
            tick_results,
            window_switcher_results,
            commands,
        });
        *controller.self_ref.borrow_mut() = Rc::downgrade(&controller);
        controller
    }

    /// Closes the floating command bar or quick panel; the main window replaces it.
    fn close_floating(&self) {
        let Some(window) = self
            .floating
            .borrow()
            .as_ref()
            .map(|surface| surface.window.clone())
        else {
            return;
        };
        // The close handler releases the slot and ends the transient query.
        window.close();
        if self
            .floating
            .borrow()
            .as_ref()
            .is_some_and(|surface| surface.window == window)
        {
            self.floating.borrow_mut().take();
        }
    }

    pub(crate) fn present(self: &Rc<Self>, application: &adw::Application) {
        // GTK asks for the activation token from the focused surface, and
        // compositors grant it only while that surface keeps the focus, so a
        // floating surface closes after the window is shown.
        let existing = self
            .window
            .borrow()
            .as_ref()
            .map(|view| view.window.clone());
        let token = self.activation_token.take();
        if let Some(window) = existing {
            // Wayland compositors raise a window only with a fresh activation token.
            if let Some(token) = &token {
                window.set_startup_id(token);
            }
            // The close button may have minimized it; present alone does not
            // restore a minimized X11 window.
            window.unminimize();
            window.present();
            self.close_floating();
            return;
        }

        let mut view_model = self.current_view_model();
        self.settle_keep_awake(&mut view_model);
        let frames = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runtime
            .camera_frames();
        let view = WindowView::new(application, &view_model, self.commands.clone(), frames);
        let weak_controller = Rc::downgrade(self);
        view.window.connect_close_request(move |window| {
            let Some(controller) = weak_controller.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let close_action = controller
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .configuration
                .ui
                .close_action;
            match close_outcome(close_action, controller.close_dialog_open.get()) {
                CloseOutcome::Ignore => glib::Propagation::Stop,
                CloseOutcome::Minimize => {
                    // The camera never keeps running behind a minimized window.
                    controller.camera_request(kestrel::CameraRequest::Stop);
                    window.minimize();
                    glib::Propagation::Stop
                }
                CloseOutcome::QuitApplication => {
                    // The camera never keeps running behind a closed window.
                    controller.camera_request(kestrel::CameraRequest::Stop);
                    // Floating surfaces keep the application alive after the
                    // main window closes, so quit the whole app.
                    let _ = controller.commands.try_send(ApplicationCommand::Quit);
                    glib::Propagation::Stop
                }
                CloseOutcome::Ask => {
                    controller.close_dialog_open.set(true);
                    window.unminimize();
                    window.present();
                    controller.show_close_dialog(window);
                    glib::Propagation::Stop
                }
            }
        });
        if let Some(token) = &token {
            view.window.set_startup_id(token);
        }
        view.window.present();
        self.close_floating();
        self.window.replace(Some(view));
        if self.setup_pending.replace(false) {
            let window = self
                .window
                .borrow()
                .as_ref()
                .map(|view| view.window.clone());
            if let Some(window) = window {
                let view_model = self.current_view_model();
                window::open_setup(&window, &view_model, &self.commands);
            }
        }
    }

    /// Asks what the first close does and saves the answer.
    fn show_close_dialog(self: &Rc<Self>, window: &adw::ApplicationWindow) {
        let dialog = adw::AlertDialog::builder()
            .heading("Keep running in the background?")
            .body(
                "Monitoring alerts, clipboard history, and recordings keep working with the \
                 window closed. Quit later from the tray, the dock's Quit Kestrel, or Ctrl+Q. \
                 Settings → Close button changes this.",
            )
            .build();
        dialog.add_response("quit", "Quit");
        dialog.add_response("keep-running", "Keep running");
        dialog.set_response_appearance("keep-running", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("keep-running"));
        dialog.set_close_response("cancel");

        let weak_controller = Rc::downgrade(self);
        let dialog_window = window.clone();
        dialog.connect_response(None, move |dialog, response| {
            dialog.close();
            let Some(controller) = weak_controller.upgrade() else {
                return;
            };
            controller.close_dialog_open.set(false);
            match response {
                "keep-running" => {
                    controller.camera_request(kestrel::CameraRequest::Stop);
                    dialog_window.minimize();
                    controller.save_close_action(CloseAction::Minimize, None);
                }
                "quit" => {
                    controller.save_close_action(CloseAction::Quit, Some(AfterCloseSave::Quit));
                }
                _ => {}
            }
        });
        dialog.present(Some(window));
    }

    /// Saves the close button choice on a worker, parking it while one runs.
    fn save_close_action(&self, close_action: CloseAction, after: Option<AfterCloseSave>) {
        self.pending_close_save.set(Some(ParkedCloseSave {
            action: close_action,
            after,
        }));
        self.dispatch_pending_close_action();
    }

    /// Starts the parked close save once no other operation runs.
    fn dispatch_pending_close_action(&self) {
        let parked = self.pending_close_save.take();
        match close_save_step(self.refreshing.get(), parked) {
            CloseSaveStep::Start(parked) => {
                self.pending_after_close_save.set(parked.after);
                self.start_operation(
                    ControllerOperation::Settings(kestrel::SettingsCommand::SetCloseAction(
                        parked.action,
                    )),
                    "kestrel-close-action",
                );
            }
            CloseSaveStep::Park(parked) => self.pending_close_save.set(Some(parked)),
            CloseSaveStep::Idle => {}
        }
    }

    fn focus(self: &Rc<Self>, application: &adw::Application, target: FocusTarget) {
        if target == FocusTarget::ShelfFloat {
            self.toggle_shelf_float(application);
            return;
        }
        if target == FocusTarget::WindowSwitcher {
            self.open_window_switcher(application, None);
            return;
        }
        if target == FocusTarget::WindowSwitcherAll {
            self.open_window_switcher(application, Some(kestrel::SwitcherMode::AllWindows));
            return;
        }
        if matches!(target, FocusTarget::CommandBar | FocusTarget::QuickPanel) {
            self.open_floating(application, target);
            return;
        }
        self.present(application);
        let window = self.window.borrow();
        let Some(view) = window.as_ref() else {
            return;
        };
        let _ = view.focus(target);
    }

    /// Opens one floating surface without raising the main window.
    fn open_floating(self: &Rc<Self>, application: &adw::Application, target: FocusTarget) {
        let startup_id = self.activation_token.take();
        let existing = self
            .floating
            .borrow()
            .as_ref()
            .map(|surface| (surface.kind, surface.window.clone()));
        if let Some((kind, window)) = existing {
            if kind == target {
                present_with(&window, startup_id.as_deref());
                return;
            }
            // Release the slot before closing; the close handler borrows it.
            self.floating.borrow_mut().take();
            window.close();
        }

        let parent = self
            .window
            .borrow()
            .as_ref()
            .map(|view| view.window.clone().upcast::<gtk::Window>());
        let surface = if target == FocusTarget::QuickPanel {
            let entries = self.quick_panel_entries();
            FloatingSurface::quick_panel(
                application,
                parent.as_ref(),
                startup_id.as_deref(),
                &self.commands,
                entries,
            )
        } else {
            let gate = self
                .command_gate(CommandLineAction::OpenCommandBar)
                .map(|gate| gate.to_string());
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .runtime
                .remember_front_window();
            FloatingSurface::command_bar(
                application,
                parent.as_ref(),
                startup_id.as_deref(),
                &self.commands,
                &self.current_view_model().command_bar,
                gate.as_deref(),
            )
        };
        let weak_controller = Rc::downgrade(self);
        surface.window.connect_close_request(move |closing| {
            let Some(controller) = weak_controller.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let owned = controller
                .floating
                .borrow()
                .as_ref()
                .is_some_and(|surface| &surface.window == closing);
            if owned {
                controller.floating.borrow_mut().take();
            }
            if target == FocusTarget::CommandBar {
                // Transient search state ends with the surface.
                let _ = controller.commands.try_send(ApplicationCommand::CommandBar(
                    CommandBarCommand::Query(String::new()),
                ));
            }
            glib::Propagation::Proceed
        });
        self.floating.replace(Some(surface));
    }

    pub(crate) fn show_message(&self, message: &str) {
        if let Some(view) = self.window.borrow().as_ref() {
            view.show_message(message);
        }
    }

    fn show_link(&self, url: &str) {
        if let Some(view) = self.window.borrow().as_ref() {
            view.show_link(url);
        }
    }

    pub(crate) fn command_gate(&self, action: CommandLineAction) -> Option<CommandGate> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runtime
            .command_gate(action)
    }

    /// Writes the feature state through the invoking command line, so a
    /// remote `--command diagnostics.dump-state` reaches the caller's stdout.
    pub(crate) fn print_diagnostics(&self, command_line: &adw::gio::ApplicationCommandLine) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runtime
            .diagnostics_state();
        crate::print_command_line(command_line, &state);
    }

    fn request_refresh(&self) {
        self.request_operation(ControllerOperation::Refresh, "kestrel-capability-refresh");
    }

    fn request_operation(&self, operation: ControllerOperation, worker_name: &'static str) {
        if self.refreshing.get() {
            if let Some(view) = self.window.borrow().as_ref() {
                view.show_message("Another operation is still running");
            }
            return;
        }
        // A plain operation can change any feature or preference, so nothing
        // keeps its stale panel.
        self.targeted.set(TargetedPanel::Full);
        self.start_operation(operation, worker_name);
    }

    /// Runs `operation` on its worker; callers gate on `refreshing`.
    fn start_operation(&self, operation: ControllerOperation, worker_name: &'static str) {
        self.refreshing.set(true);
        if let Some(view) = self.window.borrow().as_ref() {
            view.set_refreshing(true);
        }

        let state = Arc::clone(&self.state);
        let config_path = self.config_path.clone();
        let results = self.refresh_results.clone();
        let worker = thread::Builder::new()
            .name(worker_name.to_owned())
            .spawn(move || {
                let started = Instant::now();
                let result = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .run(operation, config_path.as_deref());
                log::debug!(
                    "{worker_name} finished in {} ms",
                    started.elapsed().as_millis()
                );
                // Failure text can name processes or devices; it stays in the toast.
                if result.is_err() {
                    log::warn!("{worker_name} failed");
                }
                let _ = results.send_blocking(result);
            });
        if let Err(error) = worker {
            log::warn!("{worker_name} could not start");
            self.finish_refresh(Err(format!(
                "Could not start the {worker_name} worker: {error}"
            )));
        }
    }
}

impl ApplicationController {
    /// Starts each parked search in turn; one that finds a worker busy again
    /// parks again and runs after it, so each slot is released before its
    /// search is requested.
    fn dispatch_pending_searches(&self) {
        let clipboard = self.pending_clipboard_query.borrow_mut().take();
        if let Some(query) = clipboard {
            self.request_clipboard_operation(
                ControllerOperation::Clipboard(kestrel::ClipboardCommand::Search(query)),
                "kestrel-clipboard-search",
            );
        }
        let snippet = self.pending_snippet_query.borrow_mut().take();
        if let Some(query) = snippet {
            self.request_snippet_operation(
                ControllerOperation::Snippets(SnippetsOperation::Command(SnippetsCommand::Search(
                    query,
                ))),
                "kestrel-snippet-search",
            );
        }
        let command = self.pending_command_query.borrow_mut().take();
        if let Some(query) = command {
            self.request_command_operation(
                ControllerOperation::CommandBar(CommandBarCommand::Query(query)),
                "kestrel-command-query",
            );
        }
    }

    /// Targeted updates preserve panel queries and focus.
    fn request_targeted_operation(
        &self,
        operation: ControllerOperation,
        worker_name: &'static str,
        panel: TargetedPanel,
    ) {
        // Check the operation gate before recording the targeted panel.
        if self.refreshing.get() {
            self.request_operation(operation, worker_name);
            return;
        }
        self.targeted.set(panel);
        self.start_operation(operation, worker_name);
    }

    /// Completes the running operation, then renders its result.
    fn finish_refresh(&self, result: RefreshResult) {
        self.refreshing.set(false);
        if let Some(view) = self.window.borrow().as_ref() {
            view.set_refreshing(false);
        }
        let targeted = self.targeted.replace(TargetedPanel::Full);
        let paste_staged = self.paste_pending.replace(false) && result.is_ok();
        self.apply_refresh_result(result, targeted);
        if paste_staged {
            self.begin_handoff_observation(HandoffKind::ClipboardPaste);
        }
        self.begin_pending_snippet_observation();
        // The close dialog's save may have failed; the choice to quit stands.
        if self.pending_after_close_save.take() == Some(AfterCloseSave::Quit) {
            let _ = self.commands.try_send(ApplicationCommand::Quit);
        }
        self.dispatch_pending_close_action();
        self.dispatch_pending_searches();
    }

    /// Renders a result; operation state stays with `finish_refresh`.
    fn apply_refresh_result(&self, result: RefreshResult, targeted: TargetedPanel) {
        // The floating surfaces work without the main window.
        let mut close_switcher = false;
        if let Some(surface) = self.floating.borrow().as_ref() {
            match &result {
                Ok((view_model, _message)) if surface.kind == FocusTarget::WindowSwitcher => {
                    if view_model.window_switcher.open {
                        surface.set_window_switcher(&view_model.window_switcher, None);
                    } else if !surface.is_gated() {
                        close_switcher = true;
                    }
                }
                Ok((view_model, message)) => {
                    surface.set_command_bar(&view_model.command_bar);
                    if !message.is_empty() {
                        surface.show_outcome(message);
                    }
                }
                Err(message) => surface.show_outcome(message),
            }
        }
        if close_switcher {
            self.close_floating();
        }
        // Polling, the overlay, and the colour scheme follow every result,
        // including those from the tray or command bar with no window open.
        let (view_model, message) = match result {
            Ok((view_model, message)) => (view_model, (!message.is_empty()).then_some(message)),
            Err(message) => (self.current_view_model(), Some(message)),
        };
        if let Some(surface) = self.shelf_float.borrow().as_ref() {
            // Rebuilding the rows would destroy the drag's source.
            if !surface.is_dragging() {
                surface.set_shelf(&view_model.shelf);
            }
        }
        apply_color_scheme(view_model.appearance);
        self.appearance.follow(view_model.appearance);
        let mut view_model = view_model;
        self.settle_keep_awake(&mut view_model);
        self.track_running(&view_model);
        self.overlay.set_view_model(&view_model);
        self.reconcile_tray(&view_model);
        self.publish_tray_keep_awake(&view_model);
        self.publish_tray_update(&view_model);
        self.publish_tray_shelf(&view_model);
        self.publish_tray_switcher(&view_model);
        self.publish_tray_recording(&view_model.recording);
        let window = self.window.borrow();
        let Some(view) = window.as_ref() else {
            return;
        };
        apply_targeted_panel(view, &view_model, targeted);
        if let Some(message) = message {
            view.show_message(&message);
        }
    }

    /// Starts or stops the tray entry with the tray feature.
    fn reconcile_tray(&self, view_model: &ApplicationViewModel) {
        let wanted = view_model
            .features
            .iter()
            .any(|feature| feature.id == kestrel::STATUS_NOTIFIER_ID && feature.running);
        let present = self.status_notifier.borrow().is_some();
        if wanted && !present {
            let integration = StatusNotifierIntegration::start(self.commands.clone());
            let sink = integration.readout_sink();
            let keep_awake = integration.keep_awake_sink();
            let update = integration.update_sink();
            let shelf = integration.shelf_sink();
            let switcher = integration.switcher_sink();
            let recording = integration.recording_sink();
            if sink.is_none() {
                log::warn!(
                    target: kestrel::STATUS_NOTIFIER_ID,
                    "The tray host did not accept the tray entry"
                );
            }
            *self.tray.borrow_mut() = sink;
            *self.tray_keep_awake.borrow_mut() = keep_awake;
            *self.tray_update.borrow_mut() = update;
            *self.tray_shelf.borrow_mut() = shelf;
            *self.tray_switcher.borrow_mut() = switcher;
            *self.tray_recording.borrow_mut() = recording;
            *self.status_notifier.borrow_mut() = Some(integration);
        } else if !wanted && present {
            let _ = self.stop_tray();
        }
    }

    /// Removes the tray entry and its readout icons off the GTK thread.
    pub(crate) fn stop_tray(&self) -> Option<thread::JoinHandle<()>> {
        let sink = self.tray.borrow_mut().take();
        let keep_awake = self.tray_keep_awake.borrow_mut().take();
        let update = self.tray_update.borrow_mut().take();
        let shelf = self.tray_shelf.borrow_mut().take();
        let switcher = self.tray_switcher.borrow_mut().take();
        let recording = self.tray_recording.borrow_mut().take();
        let integration = self.status_notifier.borrow_mut().take();
        thread::Builder::new()
            .name("kestrel-tray-stop".to_owned())
            .spawn(move || {
                if let Some(sink) = sink {
                    sink.close();
                }
                drop(keep_awake);
                drop(update);
                drop(shelf);
                drop(switcher);
                drop(recording);
                drop(integration);
            })
            .ok()
    }

    /// Records which features run, which decides what each tick polls.
    fn track_running(&self, view_model: &ApplicationViewModel) {
        self.monitor_running.set(view_model.monitor.running);
        self.clipboard_running.set(view_model.clipboard.running);
        self.microphone_running.set(view_model.microphone.running);
        self.audio_mixer_running.set(view_model.audio.running);
        self.speed_test_running.set(view_model.speed_test.running);
        self.shortcuts_running.set(view_model.shortcuts.running);
        self.capture_running.set(view_model.capture.running);
        self.processes_running.set(view_model.processes.running);
        self.listeners_running.set(view_model.listeners.running);
        self.screen_tools_running
            .set(view_model.screen_tools.available);
        self.camera_running.set(view_model.camera.running);
        self.recording_running.set(view_model.recording.running);
        self.overlay_running.set(view_model.overlay.running);
        self.overlay_modules.set(view_model.overlay.modules);
        self.keyboard_light_running
            .set(view_model.features.iter().any(|feature| {
                feature.id == kestrel::QuickToggleId::KeyboardLight.feature_id() && feature.running
            }));
        self.keep_awake_running
            .set(view_model.features.iter().any(|feature| {
                feature.id == kestrel::QuickToggleId::KeepAwake.feature_id() && feature.running
            }));
        self.keep_awake_timed.set(
            view_model
                .quick_toggles
                .iter()
                .find(|toggle| toggle.id == kestrel::QuickToggleId::KeepAwake)
                .and_then(|toggle| toggle.keep_awake.as_ref())
                .is_some_and(|controls| controls.timed),
        );
    }
}

impl ApplicationController {
    /// Starts or stops the preview on the GTK thread; stopping joins the
    /// camera worker, which waits at most one frame interval.
    fn camera_request(&self, request: kestrel::CameraRequest) {
        let (result, camera) = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let result = match request {
                kestrel::CameraRequest::Start(path) => guard.runtime.start_camera(&path),
                kestrel::CameraRequest::Stop => {
                    guard.runtime.stop_camera();
                    Ok(())
                }
            };
            (result, guard.runtime.camera_view_model())
        };
        self.camera_running.set(camera.running);
        if let Some(view) = self.window.borrow().as_ref() {
            view.set_camera(&camera);
            if let Err(error) = result {
                view.show_message(&error);
            }
        }
    }

    /// Stops services and session resources, deletes the chosen paths on a
    /// worker, then reports each result before quitting.
    fn begin_uninstall(
        self: &Rc<Self>,
        items: Vec<kestrel_platform::uninstall::UninstallItem>,
        application: &adw::Application,
    ) {
        if items.is_empty() {
            application.quit();
            return;
        }
        self.stop_update_check();
        self.stop_update_download();
        self.stop_update_install();
        if let Some(stopping) = self.stop_tray() {
            let _ = stopping.join();
        }
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.runtime.shutdown();
        }
        let (results, receiver) = async_channel::bounded(1);
        let spawned = thread::Builder::new()
            .name("kestrel-uninstall".to_owned())
            .spawn(move || {
                let outcomes = items
                    .into_iter()
                    .map(|item| {
                        let error = kestrel_platform::uninstall::remove(&item)
                            .err()
                            .map(|error| error.to_string());
                        (item, error)
                    })
                    .collect::<Vec<_>>();
                let _ = results.send_blocking(outcomes);
            });
        if spawned.is_err() {
            log::warn!("kestrel-uninstall could not start");
            self.show_message("The files could not be removed");
            return;
        }
        let controller = Rc::clone(self);
        let application = application.clone();
        glib::spawn_future_local(async move {
            let Ok(outcomes) = receiver.recv().await else {
                return;
            };
            window::present_uninstall_results(
                &outcomes,
                application.active_window().as_ref(),
                &controller.commands,
            );
        });
    }

    pub(crate) fn current_view_model(&self) -> ApplicationViewModel {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .view_model()
    }

    /// Applies the first view model before the first tick or command runs.
    pub(crate) fn present_initial_view_model(&self, view_model: &ApplicationViewModel) {
        self.overlay.set_view_model(view_model);
    }
}

impl ControllerState {
    fn run(&mut self, operation: ControllerOperation, config_path: Option<&Path>) -> RefreshResult {
        let message = self.execute(operation, config_path)?;
        Ok((self.view_model(), message))
    }

    /// Runs one operation and returns its message; the caller renders the view.
    fn execute(
        &mut self,
        operation: ControllerOperation,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        let logging_before = self.configuration.logging;
        let message = match operation {
            ControllerOperation::Refresh => {
                self.runtime
                    .refresh_capabilities()
                    .map_err(|error| format!("Capability refresh failed: {error:?}"))?;
                "Capability and toggle state refreshed".to_owned()
            }
            ControllerOperation::Features(command) => {
                self.run_features_operation(command, config_path)?
            }
            ControllerOperation::KeepAwake(command) => self.run_keep_awake_operation(command),
            ControllerOperation::Settings(command) => {
                self.run_settings_operation(command, config_path)?
            }
            ControllerOperation::Updates(operation) => {
                self.run_updates_operation(operation, config_path)?
            }
            ControllerOperation::DesktopEntry(command) => {
                self.run_desktop_entry_operation(command)?
            }
            ControllerOperation::Monitor(command) => {
                self.run_monitor_operation(command, config_path)?
            }
            ControllerOperation::Audio(command) => self.execute_audio(command),
            ControllerOperation::Microphone(command) => self.execute_microphone(command),
            ControllerOperation::SpeedTest(command) => self.run_speed_test_operation(command),
            ControllerOperation::Processes(operation) => {
                self.run_processes_operation(operation, config_path)?
            }
            ControllerOperation::Capture(operation) => {
                self.run_capture_operation(operation, config_path)?
            }
            ControllerOperation::AudioSettings(command) => {
                self.run_audio_settings_operation(command, config_path)?
            }
            ControllerOperation::Clipboard(command) => {
                self.run_clipboard_operation(command, config_path)?
            }
            ControllerOperation::Logging(operation) => {
                self.run_logging_operation(operation, config_path)?
            }
            ControllerOperation::Overlay(command) => {
                self.run_overlay_operation(command, config_path)?
            }
            ControllerOperation::ScreenToolsSetting(setting) => {
                self.set_screen_tools_setting(setting, config_path)?
            }
            ControllerOperation::SetRecordingSetting(setting) => {
                self.set_recording_setting(setting, config_path)?
            }
            ControllerOperation::UrlCleanup(command) => {
                self.run_url_cleanup_operation(command, config_path)?
            }
            ControllerOperation::Snippets(operation) => {
                self.run_snippets_operation(operation, config_path)?
            }
            ControllerOperation::CommandBar(command) => {
                self.run_command_bar_operation(command, config_path)?
            }
            ControllerOperation::QuickPanel(command) => {
                self.run_quick_panel_operation(command, config_path)?
            }
            ControllerOperation::Scratchpad(command) => {
                self.run_scratchpad_operation(command, config_path)?
            }
            ControllerOperation::Shelf(operation) => {
                self.run_shelf_operation(operation, config_path)?
            }
        };
        if self.configuration.logging != logging_before {
            if let Some(logger) = kestrel::logging::logger() {
                logger.apply(kestrel::logging::LogPolicy::from_configuration(
                    &self.configuration.logging,
                ));
            }
        }
        Ok(message)
    }

    fn commit_configuration(
        &mut self,
        candidate: ApplicationConfiguration,
        config_path: Option<&Path>,
        message: String,
    ) -> Result<String, String> {
        candidate
            .validate()
            .map_err(|error| format!("Invalid configuration: {error:?}"))?;
        let old = self.configuration.clone();
        self.runtime
            .apply_configuration(&candidate)
            .map_err(|error| {
                self.restore_configuration(old.clone());
                format!("Could not apply the configuration: {error:?}")
            })?;
        if let Err(error) = persist(config_path, &candidate) {
            self.restore_configuration(old);
            return Err(format!("Configuration change was not saved: {error}"));
        }
        self.configuration = candidate;
        Ok(message)
    }

    fn restore_configuration(&mut self, configuration: ApplicationConfiguration) {
        self.configuration = configuration.clone();
        let _ = self.runtime.apply_configuration(&configuration);
    }
}

pub(crate) fn persist(
    path: Option<&Path>,
    configuration: &ApplicationConfiguration,
) -> Result<(), String> {
    let path = path.ok_or_else(|| {
        "no writable configuration path is available; correct the existing configuration file \
         and restart Kestrel"
            .to_owned()
    })?;
    save(path, configuration).map_err(|error| format!("{}: {error}", path.display()))
}

fn apply_targeted_panel(
    view: &WindowView,
    view_model: &ApplicationViewModel,
    targeted: TargetedPanel,
) {
    match targeted {
        TargetedPanel::Full => view.set_view_model(view_model),
        TargetedPanel::Clipboard => view.set_clipboard(&view_model.clipboard),
        TargetedPanel::Snippets => view.set_snippets(&view_model.snippets),
        TargetedPanel::Commands => view.set_command_bar(&view_model.command_bar),
        TargetedPanel::Monitor => view.set_monitor(&view_model.monitor),
        TargetedPanel::Microphone => view.set_microphone(&view_model.microphone),
        TargetedPanel::Audio => {
            view.set_audio(&view_model.audio);
            view.set_microphone(&view_model.microphone);
        }
        TargetedPanel::SpeedTest => view.set_speed_test(&view_model.speed_test),
        TargetedPanel::Capture => view.set_capture(&view_model.capture),
        TargetedPanel::Processes => {
            view.set_processes(&view_model.processes);
            view.set_listeners(&view_model.listeners);
        }
        TargetedPanel::Scratchpad => view.set_scratchpad(&view_model.scratchpad),
        TargetedPanel::Updates => view.set_updates(&view_model.updates),
    }
}

/// Presents `window`, applying a fresh activation token when one arrived.
fn present_with(window: &gtk::Window, startup_id: Option<&str>) {
    if let Some(startup_id) = startup_id {
        window.set_startup_id(startup_id);
    }
    window.present();
}

pub(crate) fn apply_color_scheme(preference: AppearancePreference) {
    let scheme = match preference {
        AppearancePreference::System => adw::ColorScheme::Default,
        AppearancePreference::Light => adw::ColorScheme::ForceLight,
        AppearancePreference::Dark => adw::ColorScheme::ForceDark,
    };
    adw::StyleManager::default().set_color_scheme(scheme);
}

/// Opens a link or a local file in the desktop's handler; a failure shows a
/// copyable link.
fn launch_uri(controller: &Rc<ApplicationController>, uri: &str) {
    let parent = controller
        .window
        .borrow()
        .as_ref()
        .map(|view| view.window.clone());
    let controller = Rc::clone(controller);
    let shown = uri.to_owned();
    let finished = move |result: Result<(), glib::Error>| {
        if let Err(error) = result {
            // The message can name the file, so only its kind is logged.
            log::warn!(
                "kestrel-open-link failed: {} {}",
                error.domain().as_str(),
                error.code()
            );
            controller.show_link(&shown);
        }
    };
    // The open-URI portal refuses file URIs, and the link launcher sends
    // them there; the file launcher passes the file itself.
    if is_local_file_uri(uri) {
        let file = gtk::gio::File::for_uri(uri);
        gtk::FileLauncher::new(Some(&file)).launch(
            parent.as_ref(),
            gtk::gio::Cancellable::NONE,
            finished,
        );
    } else {
        gtk::UriLauncher::new(uri).launch(parent.as_ref(), gtk::gio::Cancellable::NONE, finished);
    }
}

fn is_local_file_uri(uri: &str) -> bool {
    uri.get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"))
}

pub(crate) fn dispatch_commands(
    application: &adw::Application,
    controller: &Rc<ApplicationController>,
    receiver: Receiver<ApplicationCommand>,
) {
    let application = application.clone();
    let controller = Rc::downgrade(controller);
    glib::spawn_future_local(async move {
        while let Ok(command) = receiver.recv().await {
            let Some(controller) = controller.upgrade() else {
                break;
            };
            match command {
                ApplicationCommand::PresentWindow => {
                    log::debug!(
                        target: kestrel::STATUS_NOTIFIER_ID,
                        "presenting the window for the application surface"
                    );
                    controller.present(&application);
                }
                ApplicationCommand::ActivationToken(token) => {
                    log::debug!(
                        target: kestrel::STATUS_NOTIFIER_ID,
                        "an application surface supplied an activation token"
                    );
                    controller.activation_token.replace(Some(token));
                }
                ApplicationCommand::Focus(target) => controller.focus(&application, target),
                ApplicationCommand::RefreshCapabilities => controller.request_refresh(),
                ApplicationCommand::Features(command) => {
                    features::dispatch(&controller, command);
                }
                ApplicationCommand::KeepAwake(command) => {
                    keep_awake::dispatch(&controller, command);
                }
                ApplicationCommand::Settings(command) => {
                    settings::dispatch(&controller, command);
                }
                ApplicationCommand::Updates(command) => {
                    updates::dispatch(&controller, command);
                }
                ApplicationCommand::DesktopEntry(command) => {
                    desktop_entry::dispatch(&controller, command);
                }
                ApplicationCommand::Monitor(command) => {
                    monitor::dispatch(&controller, command);
                }
                ApplicationCommand::Audio(command) => {
                    audio::dispatch_mixer(&controller, command);
                }
                ApplicationCommand::AudioSettings(command) => {
                    audio::dispatch_settings(&controller, command);
                }
                ApplicationCommand::Microphone(command) => {
                    audio::dispatch_microphone(&controller, command);
                }
                ApplicationCommand::SpeedTest(command) => {
                    speed_test::dispatch(&controller, command);
                }
                ApplicationCommand::Capture(command) => {
                    capture::dispatch(&controller, &application, command);
                }
                ApplicationCommand::Processes(command) => {
                    processes::dispatch(&controller, command);
                }
                ApplicationCommand::Logging(command) => {
                    logging::dispatch(&controller, command);
                }
                ApplicationCommand::Overlay(command) => {
                    overlay::dispatch(&controller, command);
                }
                ApplicationCommand::ScreenTools(command) => {
                    screen_tools::dispatch(&controller, command);
                }
                ApplicationCommand::Camera(request) => controller.camera_request(request),
                ApplicationCommand::Recording(command) => {
                    recording::dispatch(&controller, command);
                }
                ApplicationCommand::CopyText(text) => {
                    if let Some(view) = controller.window.borrow().as_ref() {
                        view.window.clipboard().set_text(&text);
                    }
                }
                ApplicationCommand::OpenUri(uri) => launch_uri(&controller, &uri),
                ApplicationCommand::Clipboard(command) => {
                    clipboard::dispatch(&controller, command);
                }
                ApplicationCommand::UrlCleanup(command) => {
                    url_cleanup::dispatch(&controller, command);
                }
                ApplicationCommand::Snippets(command) => {
                    snippets::dispatch(&controller, command);
                }
                ApplicationCommand::CommandBar(command) => {
                    command_bar::dispatch(&controller, command);
                }
                ApplicationCommand::QuickPanel(command) => {
                    quick_panel::dispatch(&controller, command);
                }
                ApplicationCommand::WindowSwitcher(command) => {
                    window_switcher::dispatch(&controller, command);
                }
                ApplicationCommand::Shelf(command) => {
                    shelf::dispatch(&controller, &application, command);
                }
                ApplicationCommand::Scratchpad(command) => {
                    scratchpad::dispatch(&controller, command);
                }
                ApplicationCommand::Uninstall(items) => {
                    controller.begin_uninstall(items, &application);
                }
                ApplicationCommand::Quit => application.quit(),
            }
        }
    });
}

pub(crate) fn dispatch_refresh_results(
    controller: &Rc<ApplicationController>,
    receiver: Receiver<RefreshResult>,
) {
    let controller = Rc::downgrade(controller);
    glib::spawn_future_local(async move {
        while let Ok(result) = receiver.recv().await {
            let Some(controller) = controller.upgrade() else {
                break;
            };
            controller.finish_refresh(result);
        }
    });
}
