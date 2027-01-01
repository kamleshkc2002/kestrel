//! Application configuration and runtime composition.

pub mod appearance;
mod autostart;
pub mod bug_report;
mod command_bar;
pub mod command_line;
mod config;
pub mod desktop_entry;
pub mod logging;
mod private_file;
mod runtime;
pub mod setup;
mod shelf_store;
mod snippets;
#[cfg(test)]
mod stability;
mod status_notifier;
pub mod text_lines;
mod tray_icon;
pub mod uninstall;
pub mod update_state;
pub mod view_model;
pub mod whats_new;

pub use autostart::{disable, enable, unavailable_reason as autostart_unavailable_reason};
pub use command_bar::{load_ranking, ranking_path, save_ranking};
pub use config::{
    ConfigurationWarning, LoadedConfiguration, configuration_path, export_file, import_file, load,
    save,
};
pub use kestrel_core::{
    AlertKind, AppearancePreference, AudioDisconnectPolicy, AudioOutputSwitch,
    CaptureAfterScreenshot, ClipboardLayout, ClipboardPasteKeys, CloseAction, KeepAwakeDuration,
    MonitorReadout, NetworkRateUnit, UpdateCheck,
};
pub use kestrel_core::{Snippet, SnippetProviderPreference};
pub use kestrel_platform::capture::CaptureMode;
pub use kestrel_platform::clipboard::ClipboardEntryKind;
pub use kestrel_platform::quick_toggles::{QuickToggleId, QuickToggleMutation};
pub use kestrel_platform::recording::{AudioTrack, RecordingSource};
pub use kestrel_platform::screen_tools::{ALL_SCREEN_TOOLS, ScreenTool};
pub use kestrel_platform::uninstall::{
    BinaryInstallation, Uninstall, UninstallItem, UninstallItemKind, UninstallPreview,
};
pub use kestrel_platform::upower::{PeripheralCharge, PeripheralKind};
pub use kestrel_platform::windows::WindowHandle;
pub use kestrel_services::audio::{AudioCommand, AudioCycleDirection};
pub use kestrel_services::camera::CameraFrameSlot;
pub use kestrel_services::capture::{
    CaptureId,
    image::{
        CanvasExpansion, Color, DEFAULT_SPOTLIGHT_DIM_PERCENT, EditOperation, EditPlan,
        MAX_CANVAS_PADDING, MAX_CANVAS_PIXELS, MAX_PASTED_IMAGES, MAX_SPOTLIGHT_DIM_PERCENT,
        MIN_SPOTLIGHT_DIM_PERCENT, Rect, RgbaImage, decode_png,
    },
};
pub use kestrel_services::clipboard::{
    ClipboardCommand as ClipboardServiceCommand, ClipboardLifecycle,
};
pub use kestrel_services::microphone::MicrophoneCommand;
pub use kestrel_services::quick_toggles::QuickToggleCommand;
pub use kestrel_services::screen_tools::Selection;
pub use kestrel_services::snippets::{InsertionReport, SnippetMatch};
pub use kestrel_services::window_switcher::{
    FEATURE_ID as WINDOW_SWITCHER_ID, FocusHistory, SwitcherAvailability, SwitcherCommit,
    SwitcherDirection, SwitcherMode, SwitcherOptions, SwitcherSession, WindowSwitcherEntry,
    WindowSwitcherSnapshot,
};
pub use runtime::{
    ApplicationRuntime, ApplicationWindowDecision, CleanLinkOutcome, FeaturePreset,
    HostCapabilities, OVERLAY_ID, SCRATCHPAD_ID, SnippetSaveError, WindowSwitcherCommitOutcome,
    WindowSwitcherOpen, WindowSwitcherRefresh, WindowSwitcherRefreshApplied,
    WindowSwitcherRefreshOutcome, run_process_action,
};
pub use snippets::{load_snippets, save_snippets, snippet_path};
pub use status_notifier::{
    FEATURE_ID as STATUS_NOTIFIER_ID, StatusNotifierIntegration, TrayKeepAwake, TrayKeepAwakeSink,
    TrayReadout, TrayReadoutSink, TrayRecording, TrayRecordingSink, TrayShelf, TrayShelfSink,
    TraySwitcher, TraySwitcherSink, TrayUpdate, TrayUpdateSink,
};
pub use view_model::{
    ApplicationViewModel, AudioOutputViewModel, AudioStreamViewModel, AudioViewModel,
    CameraViewModel, CaptureEntryViewModel, CaptureViewModel, ClipboardItemViewModel,
    ClipboardPinStoreViewModel, ClipboardPreviewViewModel, ClipboardViewModel, CommandBarViewModel,
    CommandProvider, ConfirmationViewModel, CoreGroupViewModel, DevicePriorityViewModel,
    FeatureViewModel, KeepAwakeStamp, ListenersViewModel, MicrophoneViewModel, MonitorViewModel,
    OutputKind, OverviewTool, OverviewToolAction, OverviewToolViewModel, OverviewToolsViewModel,
    ProcessRowViewModel, ProcessesViewModel, QuickToggleControlViewModel, QuickToggleViewModel,
    RecordingControls, RecordingExportViewModel, RecordingViewModel, ScratchpadViewModel,
    ScreenToolResultViewModel, ScreenToolsViewModel, SetupPresetViewModel, SetupSensitiveViewModel,
    SetupViewModel, ShortcutsViewModel, SnippetDraft, SnippetDraftError, SnippetDraftField,
    SnippetDraftViewModel, SnippetsViewModel, SpeedTestViewModel, TurnOnViewModel, UpdateAction,
    UpdateInstallViewModel, UpdateOfferViewModel, UpdatePhaseViewModel, UpdatesViewModel,
    WhatsNewSection, WhatsNewViewModel, WindowSwitcherCapabilityRowViewModel,
    WindowSwitcherCapabilityViewModel, WindowSwitcherEntryViewModel, WindowSwitcherViewModel,
    output_icon, shortcut_label,
};

/// Command-bar actions from the window, settings, and ranked results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandBarCommand {
    /// Runs the command bar query whose results the window shows.
    Query(String),
    /// Runs a ranked result.
    Run(String),
    Pin {
        id: String,
        pinned: bool,
    },
    /// Clears the learned ranking.
    ResetRanking,
    /// Sets how many results the bar shows at most.
    SetResultLimit(u32),
    /// Enables or disables a result provider.
    SetProvider(CommandProviderSwitch),
}

/// Window switcher actions from the floating surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSwitcherCommand {
    /// Moves the highlight forward or backward, wrapping around.
    Move(SwitcherDirection),
    /// Switches to the selected window, or one clicked in the list.
    Commit { handle: Option<WindowHandle> },
    /// Closes the switcher without switching.
    Cancel,
}

/// Editable window switcher preferences from Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSwitcherSetting {
    /// The default listing mode for `windows.switcher`.
    Mode(SwitcherMode),
    /// Whether minimized windows stay listed.
    IncludeMinimized(bool),
    /// Whether fullscreen windows stay listed.
    IncludeFullscreen(bool),
    /// Whether the switcher skips its animations.
    ReduceMotion(bool),
}

/// Command-bar provider switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandProviderSwitch {
    Applications(bool),
    Files(bool),
    Scripts(bool),
    Emoji(bool),
    Windows(bool),
    Clipboard(bool),
}

/// Snippet library, search, and editor actions from the Notes page, and the
/// snippet settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnippetsCommand {
    /// Renders and types a stored snippet.
    Insert(String),
    /// Validates and stores a snippet.
    Save {
        name: String,
        folder: String,
        trigger: String,
        content: String,
    },
    Delete(String),
    /// Runs the snippet search whose results the window shows.
    Search(String),
    /// Loads one stored snippet into the editor.
    Edit(String),
    /// Opens an empty editor for a new snippet.
    New,
    /// Closes the editor without saving.
    Cancel,
    SetLimit(SnippetLimit),
    SetProvider(SnippetProviderPreference),
}

/// Snippet bound edited from settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnippetLimit {
    ContentBytes(u32),
    ClipboardBytes(u32),
    InsertTimeoutMillis(u64),
}

/// Recent-capture bound from the settings group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureLimit {
    MaxEntries(u32),
    MaxTotalMegabytes(u32),
    MaxAgeHours(u32),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureFollowUpAction {
    Open,
    Edit,
    Copy,
}

/// Process inspector setting edited from Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessLimit {
    RefreshMillis(u32),
    MaxRows(u32),
}

/// One logging setting changed on the Settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoggingSetting {
    Debug(bool),
    RetentionDays(u32),
    MaxTotalMegabytes(u32),
}

/// A status overlay module switched on the Settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayModule {
    Microphone,
    Recording,
    Alerts,
    Volume,
    MicrophoneLevel,
    KeyboardLight,
    KeyboardLayout,
    Accessories,
    KeepAwake,
}

/// Scratchpad bound edited from Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScratchpadLimit {
    MaxNotes(u32),
    MaxNoteBytes(u32),
    MaxAgeDays(u32),
}

/// Screen tool setting edited from Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenToolsSetting {
    OcrLanguage(String),
    OcrTimeoutSeconds(u32),
}

/// Screen tool action from the window or the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenToolRequest {
    /// Captures a frame or opens the color picker.
    Begin(ScreenTool),
    /// Hands the selection view's choice over for processing.
    Select(Selection),
    Cancel,
    /// Clears the shown result.
    Dismiss,
}

/// Screen tool actions from the window or the command line, and the
/// text-reading settings from Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenToolsCommand {
    Request(ScreenToolRequest),
    SetSetting(ScreenToolsSetting),
}

/// Camera preview action from the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CameraRequest {
    /// Opens this camera; it must be one the window listed.
    Start(std::path::PathBuf),
    Stop,
}

/// Screen recording action from the window or the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingRequest {
    /// Uses the page's preferred source, favoring a whole screen.
    StartDefault,
    /// Asks the desktop to share this source and records it.
    Start(RecordingSource),
    /// The area view's choice; `None` records the whole frame.
    ChooseArea(Option<Rect>),
    Pause,
    Resume,
    /// Completes the take.
    Stop,
    /// Ends the session and discards what was recorded.
    Cancel,
    /// Clears the finished or failed outcome.
    Dismiss,
    /// Removes a listed take.
    Delete(std::path::PathBuf),
    /// Writes `start..end` of a listed take to a new file.
    Export {
        take: std::path::PathBuf,
        start: std::time::Duration,
        end: std::time::Duration,
        destination: std::path::PathBuf,
    },
    /// Stops the running export and removes its partial file.
    CancelExport,
    /// Clears the finished or failed export.
    DismissExport,
}

/// Frame of the take being trimmed at a position, for the trim preview.
pub type TrimPreview =
    std::sync::Arc<dyn Fn(std::time::Duration) -> Result<RgbaImage, String> + Send + Sync>;

/// Recording default changed in the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingSetting {
    Framerate(u32),
    Cursor(bool),
    Track(AudioTrack, bool),
    /// Records one application's playback; the whole output for `None`.
    SystemAudioApplication(Option<String>),
}

/// Screen recording: start, stop, and area requests, the trim editor, and the
/// recording defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingCommand {
    Request(RecordingRequest),
    /// Opens the trim editor for a listed take.
    Trim(std::path::PathBuf),
    SetSetting(RecordingSetting),
}

/// Bounded clipboard retention value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardLimit {
    Items(u32),
    ItemBytes(u32),
    ImageBytes(u32),
    FileEntries(u32),
    MaxAgeHours(u32),
    ClearSeconds(u64),
    /// How long a saved pin is kept, in days.
    PinnedMaxAgeDays(u32),
}

/// Direction for ordered readouts, device rankings, and pinned applications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelMoveDirection {
    Up,
    Down,
}

/// A monitoring preference edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorSetting {
    NetworkRateUnit(NetworkRateUnit),
    PerCoreCpu(bool),
    TrayReadout {
        readout: MonitorReadout,
        shown: bool,
    },
}

/// Monitoring page and settings edits: readouts, units, local addresses, and
/// the alert rules.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MonitorCommand {
    SetReadoutVisible {
        readout: MonitorReadout,
        visible: bool,
    },
    /// Monitoring units, per-core load, and tray readouts.
    SetSetting(MonitorSetting),
    /// Reads local addresses into the monitoring panel, or hides them.
    ShowLocalAddresses(bool),
    MoveReadout {
        readout: MonitorReadout,
        direction: PanelMoveDirection,
    },
    SetAlertEnabled {
        kind: AlertKind,
        enabled: bool,
    },
    SetAlertThreshold {
        kind: AlertKind,
        threshold: f64,
    },
    /// How long a reading must stay past the threshold before alerting.
    SetAlertSustain {
        kind: AlertKind,
        duration: std::time::Duration,
    },
}

/// The user-requested network speed test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedTestCommand {
    /// Starts a user-requested speed test.
    Start,
    /// Cancels the speed test.
    Cancel,
}

impl MonitorSetting {
    /// Applies the edit within bounds; false when nothing changed.
    pub fn apply(self, monitoring: &mut kestrel_core::MonitorConfiguration) -> bool {
        match self {
            Self::NetworkRateUnit(unit) => {
                unit != std::mem::replace(&mut monitoring.network_rate_unit, unit)
            }
            Self::PerCoreCpu(enabled) => {
                enabled != std::mem::replace(&mut monitoring.per_core_cpu, enabled)
            }
            Self::TrayReadout { readout, shown } => {
                let tray = &mut monitoring.tray_readouts;
                let present = tray.contains(&readout);
                if shown && !present && tray.len() < kestrel_core::MAX_TRAY_READOUTS {
                    tray.push(readout);
                    true
                } else if !shown && present {
                    tray.retain(|entry| *entry != readout);
                    true
                } else {
                    false
                }
            }
        }
    }
}

/// The server side a device ranking applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioDirection {
    Output,
    Input,
}

/// Edit to saved device rankings, pinned mixer applications, or mixer
/// exclusions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioPreferenceEdit {
    /// Appends a device name to the ranking.
    Rank {
        direction: AudioDirection,
        name: String,
    },
    Unrank {
        direction: AudioDirection,
        name: String,
    },
    MoveDevice {
        direction: AudioDirection,
        name: String,
        toward: PanelMoveDirection,
    },
    Follow {
        direction: AudioDirection,
        follow: bool,
    },
    /// Appends an application identity to the pinned list.
    Pin(String),
    Unpin(String),
    MovePinned {
        application_id: String,
        toward: PanelMoveDirection,
    },
    /// Leaves an application out of mixer control.
    ExcludeApplication(String),
    /// Restores an application to mixer control.
    IncludeApplication(String),
}

impl AudioPreferenceEdit {
    /// Applies the edit within the configured bounds; false when nothing changed.
    pub fn apply(&self, audio: &mut kestrel_core::AudioConfiguration) -> bool {
        fn ranking(
            audio: &mut kestrel_core::AudioConfiguration,
            direction: AudioDirection,
        ) -> &mut Vec<String> {
            match direction {
                AudioDirection::Output => &mut audio.output_priority,
                AudioDirection::Input => &mut audio.input_priority,
            }
        }
        match self {
            Self::Rank { direction, name } => append_bounded(
                ranking(audio, *direction),
                name,
                kestrel_core::MAX_AUDIO_PRIORITY_DEVICES,
            ),
            Self::Unrank { direction, name } => remove_entry(ranking(audio, *direction), name),
            Self::MoveDevice {
                direction,
                name,
                toward,
            } => move_entry(ranking(audio, *direction), name, *toward),
            Self::Follow { direction, follow } => {
                let current = match direction {
                    AudioDirection::Output => &mut audio.follow_output_priority,
                    AudioDirection::Input => &mut audio.follow_input_priority,
                };
                *follow != std::mem::replace(current, *follow)
            }
            Self::Pin(application_id) => append_bounded(
                &mut audio.mixer_favorites,
                application_id,
                kestrel_core::MAX_MIXER_FAVORITES,
            ),
            Self::Unpin(application_id) => remove_entry(&mut audio.mixer_favorites, application_id),
            Self::MovePinned {
                application_id,
                toward,
            } => move_entry(&mut audio.mixer_favorites, application_id, *toward),
            Self::ExcludeApplication(application_id) => append_bounded(
                &mut audio.excluded_apps,
                application_id,
                kestrel_core::MAX_MIXER_EXCLUSIONS,
            ),
            Self::IncludeApplication(application_id) => {
                remove_entry(&mut audio.excluded_apps, application_id)
            }
        }
    }
}

fn append_bounded(list: &mut Vec<String>, entry: &str, limit: usize) -> bool {
    list.push(entry.to_owned());
    let valid = kestrel_core::valid_audio_identity_list(list, limit);
    if !valid {
        list.pop();
    }
    valid
}

fn remove_entry(list: &mut Vec<String>, entry: &str) -> bool {
    let before = list.len();
    list.retain(|existing| existing != entry);
    list.len() != before
}

pub fn move_entry<T: PartialEq>(list: &mut [T], entry: &T, toward: PanelMoveDirection) -> bool {
    let Some(index) = list.iter().position(|existing| existing == entry) else {
        return false;
    };
    let target = match toward {
        PanelMoveDirection::Up => index.checked_sub(1),
        PanelMoveDirection::Down => (index + 1 < list.len()).then_some(index + 1),
    };
    let Some(target) = target else { return false };
    list.swap(index, target);
    true
}

/// A window control a command can focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusTarget {
    /// The Overview page, where the update banner is.
    Overview,
    CommandBar,
    QuickPanel,
    /// The floating window switcher surface.
    WindowSwitcher,
    /// The floating window switcher surface in all-windows mode.
    WindowSwitcherAll,
    Clipboard,
    /// The Shelf page, where entries are listed.
    Shelf,
    /// The floating shelf surface, opened beside other windows.
    ShelfFloat,
    Capture,
    Processes,
    Scratchpad,
    /// The Monitoring page, where active alerts are listed.
    Monitoring,
    /// The Audio page with the mixer.
    Audio,
    /// The Notes page, where the snippet library leads.
    Snippets,
    /// The speed test on the Monitoring page, scrolled into view.
    SpeedTest,
    /// The camera preview on the Capture page, scrolled into view.
    Camera,
    /// The Feature Hub, where features are switched.
    FeatureHub,
    /// The Command bar page, where command sources are configured.
    Commands,
    /// The Shortcuts page, where keybindings are edited.
    Shortcuts,
    /// The Settings page, where general and overlay settings live.
    Settings,
}

/// A process action the user can confirm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessActionKind {
    /// SIGTERM, then a short wait.
    Terminate,
    /// SIGKILL.
    Kill,
    /// Restart through the process's user unit or desktop launch;
    /// `escalate` sends SIGKILL to scope members that outlive the stop timeout.
    Restart { escalate: bool },
}

/// Process inspector requests from the window, Settings, or a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessesCommand {
    Search(String),
    Refresh,
    Confirm {
        identity: kestrel_platform::processes::ProcessIdentity,
        action: ProcessActionKind,
    },
    Run {
        identity: kestrel_platform::processes::ProcessIdentity,
        action: ProcessActionKind,
    },
    /// Changes one inspector bound from Settings.
    SetLimit(ProcessLimit),
}

/// Shelf entries, the floating shelf, and the install handoff for dropped files.
#[derive(Debug, Clone, PartialEq)]
pub enum ShelfCommand {
    /// Adds dropped or pasted content to the shelf.
    Add(kestrel_services::shelf::ShelfInput),
    /// Adds the current clipboard text, link, or files.
    AddClipboard,
    Remove(u64),
    Pin(u64, bool),
    Clear {
        include_pinned: bool,
    },
    /// Copies one entry through the window's clipboard.
    Copy(u64),
    /// Opens one image entry, or an image file entry, in the capture editor.
    EditImage(u64),
    /// Classifies a package or disk-image file and offers its default app.
    InstallHandoff {
        path: std::path::PathBuf,
    },
    /// Launches the confirmed app with the classified file.
    ConfirmInstallHandoff {
        target: kestrel_platform::install_handoff::InstallTarget,
        provider: kestrel_platform::install_handoff::Provider,
    },
    /// Keeps entries in a private file across restarts.
    SetKeep(bool),
    /// Adds every new screenshot to the shelf.
    SetAddScreenshots(bool),
    /// Moves one file entry into a folder the dialog confirmed.
    Move {
        id: u64,
        dest_dir: std::path::PathBuf,
        expected: kestrel_platform::file_actions::FileIdentity,
    },
    /// Renames one file entry after the dialog confirmed its identity.
    Rename {
        id: u64,
        new_name: String,
        expected: kestrel_platform::file_actions::FileIdentity,
    },
    /// Shows one file entry in the file manager, or opens its folder.
    Reveal(u64),
    /// Opens the floating shelf without closing it when it is already open.
    OpenFloat,
}

/// Audio settings from Settings and the device rankings on the Audio page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioSettingsCommand {
    /// Mixer amplification ceiling.
    BoostPercent(u8),
    OutputSwitch(AudioOutputSwitch),
    DisconnectPolicy(AudioDisconnectPolicy),
    DisconnectVolumePercent(u8),
    IncludeInactiveStreams(bool),
    /// Device rankings and pinned mixer applications.
    Preference(AudioPreferenceEdit),
}

/// Clipboard history, paste, search and preview, saved pins, and the
/// clipboard settings, from the window, the command bar, Settings, or the
/// command line.
#[derive(Debug, Clone, PartialEq)]
pub enum ClipboardCommand {
    /// Clipboard history mutation.
    History(ClipboardServiceCommand),
    /// Puts an entry on the clipboard, hides the window, and pastes it into
    /// the previous application.
    Paste {
        item_id: u64,
        plain_text: bool,
    },
    /// Pastes a text entry as plain text into the previous application, then
    /// puts back the clipboard content from before the paste.
    PastePlainText {
        item_id: u64,
    },
    /// The keystroke a paste sends.
    SetPasteKeys(ClipboardPasteKeys),
    /// Bounded clipboard search.
    Search(String),
    /// Bounded entry preview.
    Preview(u64),
    /// Reads the text in an image entry and copies it without retaining it.
    CopyImageText(u64),
    SetLayout(ClipboardLayout),
    SetLimit(ClipboardLimit),
    /// Turns the second opt-in on; turning it off asks about the store.
    SetKeepPinned {
        keep_pinned: bool,
        delete_saved: bool,
    },
    /// Deletes the encrypted store's file and its keyring item.
    WipeSavedPins,
    /// Discards an unreadable store and starts a fresh one.
    ResetSavedPins,
    SetFilterSensitive(bool),
    SetPastePlainText(bool),
    /// Saves one clipboard image entry as a bounded PNG.
    ExportImage {
        entry_id: u64,
        dest: std::path::PathBuf,
        replace: bool,
    },
}

/// Link cleanup settings from Settings, and cleaning the clipboard's link
/// from the command bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlCleanupCommand {
    /// Cleans a single copied link as soon as it is copied.
    SetAutomatic(bool),
    /// Replaces the extra parameter names that apply to every site.
    SetExtraGlobal(Vec<String>),
    /// Upserts one site rule, keeping its parameters when it is switched off.
    SetSite {
        host: String,
        enabled: bool,
        params: Vec<String>,
    },
    /// Runs a manual clean of the single link on the clipboard.
    CleanLink,
}

/// Keep-awake sessions from the window, tray, overlay, or command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepAwakeCommand {
    /// Starts or restarts a session and makes its length the choice.
    Start(KeepAwakeDuration),
    /// Releases the inhibitor and clears the session.
    Stop,
    /// Stores the length, restarting a running session from now.
    SetChoice(KeepAwakeDuration),
}

/// Status overlay settings from the Settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayCommand {
    /// Shows or hides one status overlay module.
    SetModule { module: OverlayModule, shown: bool },
    /// Sets both accessory battery levels together.
    SetAccessoryLevels { warning: u8, critical: u8 },
    /// A keyboard layout change was announced; the controller reads the latest
    /// snapshot and shows it when its revision moved.
    KeyboardLayoutChanged,
}

/// Quick panel settings from the Settings page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickPanelCommand {
    /// Replaces the favorites, in display order.
    SetFavorites(Vec<String>),
}

/// Feature switches, presets, first-launch setup, and quick toggles from the
/// Feature Hub, Overview, Settings, setup, and the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeaturesCommand {
    /// Sets a quick toggle's observed state.
    QuickToggle(QuickToggleCommand),
    /// Flips a quick toggle from its current observed state.
    FlipQuickToggle(QuickToggleId),
    SetFeatureEnabled {
        feature_id: String,
        enabled: bool,
    },
    ApplyPreset(FeaturePreset),
    /// Finishes first-launch setup: the chosen preset, minus the features
    /// left off. No preset changes nothing.
    FinishSetup {
        preset: Option<FeaturePreset>,
        left_off: Vec<String>,
        update_check: kestrel_core::UpdateCheck,
    },
    /// Records setup as done without changing any feature.
    SkipSetup,
    UndoPreset,
}

/// Scratchpad tab and editor actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScratchpadCommand {
    New(String),
    Rename {
        id: u64,
        title: String,
    },
    Switch(u64),
    Close(u64),
    Update {
        id: u64,
        text: String,
    },
    RemoveExpired,
    Export {
        id: u64,
        destination: std::path::PathBuf,
    },
    /// Changes one scratchpad bound from Settings.
    SetLimit(ScratchpadLimit),
}
/// Update checks, the update banner, and the self-update download, install,
/// and rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdatesCommand {
    /// Saves the answer to the one-time update-check question.
    SetCheck(kestrel_core::UpdateCheck),
    /// Runs an update check now, without waiting for the daily interval.
    CheckNow,
    /// Hides the update banner for the offered version.
    Dismiss,
    /// Downloads the offered AppImage and checks its signature.
    Download,
    /// Stops a running update download and removes its temporary files.
    CancelDownload,
    /// Installs the verified AppImage and restarts into it.
    InstallAndRestart,
    /// Restores the previous AppImage and restarts into it.
    RollBack,
}

/// How a finished update check ended, for the caller's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    /// Consent was withdrawn while the check ran; the result is discarded.
    Ignored,
    UpToDate,
    Available(kestrel_core::ReleaseInfo),
    Failed(String),
}

/// Appearance, the close button, autostart, what's new, shortcuts, and the
/// configuration import and export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsCommand {
    SetAppearance(AppearancePreference),
    SetCloseAction(CloseAction),
    SetAutostart(bool),
    /// Changes a window switcher preference and saves it at once.
    SetWindowSwitcher(WindowSwitcherSetting),
    /// Offer this release's notes on Overview after an update.
    SetWhatsNew(bool),
    /// The user opened this release's notes; record the version as seen.
    MarkWhatsNewRead,
    /// Sets a command ID's global shortcut, or removes it for `None`.
    SetShortcut {
        command: String,
        trigger: Option<kestrel_core::ShortcutTrigger>,
    },
    ImportConfiguration(std::path::PathBuf),
    ExportConfiguration(std::path::PathBuf),
}

/// Logging settings, the log folder and its files, and the problem report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoggingCommand {
    /// Changes one logging setting on the Settings page.
    Set(LoggingSetting),
    /// Opens the log folder in the file manager.
    OpenLogFolder,
    /// Opens the prefilled bug report form.
    ReportProblem,
    /// Deletes every log file.
    ClearLogs,
}

/// The applications-menu entry offer and its removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopEntryCommand {
    /// Writes the applications-menu entry for this AppImage.
    Add,
    /// Hides the applications-menu offer for good.
    Dismiss,
    /// Removes the applications-menu entry Kestrel wrote.
    Remove,
}

/// Command from an application entry surface.
#[derive(Debug, Clone, PartialEq)]
pub enum ApplicationCommand {
    PresentWindow,
    /// An XDG activation token from a tray host; the next presentation uses it.
    ActivationToken(String),
    /// Presents the window and focuses one control.
    Focus(FocusTarget),
    RefreshCapabilities,
    /// Feature switches, presets, first-launch setup, and quick toggles.
    Features(FeaturesCommand),
    /// Keep-awake sessions and their chosen length.
    KeepAwake(KeepAwakeCommand),
    /// Appearance, the close button, autostart, what's new, shortcuts, and the
    /// configuration import and export.
    Settings(SettingsCommand),
    /// Update checks, the banner, and the self-update.
    Updates(UpdatesCommand),
    /// The applications-menu entry offer and its removal.
    DesktopEntry(DesktopEntryCommand),
    /// Monitoring readouts, settings, local addresses, and alerts.
    Monitor(MonitorCommand),
    /// Mixer mutation.
    Audio(AudioCommand),
    /// Microphone mutation.
    Microphone(MicrophoneCommand),
    /// Starts or cancels the speed test.
    SpeedTest(SpeedTestCommand),
    AudioSettings(AudioSettingsCommand),
    /// Clipboard history, paste, search and preview, saved pins, and the
    /// clipboard settings.
    Clipboard(ClipboardCommand),
    /// Logging settings, the log folder and its files, and the problem report.
    Logging(LoggingCommand),
    Overlay(OverlayCommand),
    Processes(ProcessesCommand),
    Camera(CameraRequest),
    Recording(RecordingCommand),
    CopyText(String),
    OpenUri(String),
    ScreenTools(ScreenToolsCommand),
    /// Link cleanup settings and cleaning the clipboard's link.
    UrlCleanup(UrlCleanupCommand),
    /// Snippet library, editor, and settings actions.
    Snippets(SnippetsCommand),
    /// Scratchpad tab and editor actions.
    Scratchpad(ScratchpadCommand),
    /// Shelf entries, the floating shelf, and the install handoff.
    Shelf(ShelfCommand),
    /// Command bar queries, ranked results, ranking, and providers.
    CommandBar(CommandBarCommand),
    QuickPanel(QuickPanelCommand),
    /// Window switcher selection, commit, and cancel.
    WindowSwitcher(WindowSwitcherCommand),

    Capture(CaptureCommand),
    /// Removes the chosen Kestrel-owned paths after stopping services, then
    /// quits.
    Uninstall(Vec<UninstallItem>),
    Quit,
}

/// Screenshot actions from the window, the editor, a notification, or the
/// command line, and the capture settings.
#[derive(Debug, Clone, PartialEq)]
pub enum CaptureCommand {
    /// `None` uses the provider's preferred mode.
    Begin(Option<CaptureMode>),
    Cancel,
    /// Puts the image on the clipboard.
    Copy(CaptureId),
    /// Recognizes the stored image's text and puts it on the clipboard.
    CopyText(CaptureId),
    Save {
        id: CaptureId,
        destination: std::path::PathBuf,
    },
    /// Opens the editor on the newest capture.
    EditLatest,
    /// Opens the editor on a capture.
    Edit(CaptureId),
    /// Stores the edited image as a new capture.
    SaveEdit {
        id: CaptureId,
        plan: EditPlan,
    },
    Delete(CaptureId),
    Clear,
    /// Acts on a screenshot after it is taken, from its notification or the
    /// After a screenshot setting.
    FollowUp {
        id: CaptureId,
        action: CaptureFollowUpAction,
    },
    SetLimit(CaptureLimit),
    SetAfterScreenshot(CaptureAfterScreenshot),
}

#[cfg(test)]
mod tests {
    use super::{AudioDirection, AudioPreferenceEdit, PanelMoveDirection};
    use kestrel_core::{AudioConfiguration, MAX_MIXER_FAVORITES};

    #[test]
    fn rankings_reorder_within_bounds_and_report_no_ops() {
        let mut audio = AudioConfiguration::default();
        let rank = |name: &str| AudioPreferenceEdit::Rank {
            direction: AudioDirection::Output,
            name: name.to_owned(),
        };
        assert!(rank("speakers").apply(&mut audio));
        assert!(rank("headset").apply(&mut audio));
        assert!(!rank("headset").apply(&mut audio), "already ranked");
        assert!(!rank("").apply(&mut audio), "blank name");
        let up = AudioPreferenceEdit::MoveDevice {
            direction: AudioDirection::Output,
            name: "headset".to_owned(),
            toward: PanelMoveDirection::Up,
        };
        assert!(up.apply(&mut audio));
        assert!(!up.apply(&mut audio), "already first");
        assert_eq!(audio.output_priority, ["headset", "speakers"]);
        assert!(audio.input_priority.is_empty(), "directions are separate");
        let follow = |follow| AudioPreferenceEdit::Follow {
            direction: AudioDirection::Output,
            follow,
        };
        assert!(follow(true).apply(&mut audio));
        assert!(!follow(true).apply(&mut audio), "already following");
        assert!(audio.follow_output_priority);
        assert!(!audio.follow_input_priority, "directions are separate");
        assert!(follow(false).apply(&mut audio));
        assert!(!audio.follow_output_priority);
        assert!(
            AudioPreferenceEdit::Unrank {
                direction: AudioDirection::Output,
                name: "headset".to_owned(),
            }
            .apply(&mut audio)
        );
        assert_eq!(audio.output_priority, ["speakers"]);
    }

    #[test]
    fn tray_readouts_stop_at_the_limit_and_report_no_ops() {
        use super::{MonitorReadout, MonitorSetting};
        let mut monitoring = kestrel_core::MonitorConfiguration::default();
        let tray = |readout, shown| MonitorSetting::TrayReadout { readout, shown };
        assert!(tray(MonitorReadout::Cpu, true).apply(&mut monitoring));
        assert!(
            !tray(MonitorReadout::Cpu, true).apply(&mut monitoring),
            "already shown"
        );
        assert!(tray(MonitorReadout::Memory, true).apply(&mut monitoring));
        assert!(tray(MonitorReadout::Battery, true).apply(&mut monitoring));
        assert!(
            !tray(MonitorReadout::Gpu, true).apply(&mut monitoring),
            "tray is full"
        );
        assert!(tray(MonitorReadout::Memory, false).apply(&mut monitoring));
        assert_eq!(
            monitoring.tray_readouts,
            [MonitorReadout::Cpu, MonitorReadout::Battery]
        );
        assert!(!MonitorSetting::PerCoreCpu(false).apply(&mut monitoring));
        assert!(MonitorSetting::PerCoreCpu(true).apply(&mut monitoring));
    }

    #[test]
    fn pinning_stops_at_the_limit() {
        let mut audio = AudioConfiguration::default();
        for index in 0..MAX_MIXER_FAVORITES {
            assert!(AudioPreferenceEdit::Pin(format!("app-{index}")).apply(&mut audio));
        }
        assert!(!AudioPreferenceEdit::Pin("one-more".to_owned()).apply(&mut audio));
        assert_eq!(audio.mixer_favorites.len(), MAX_MIXER_FAVORITES);
        assert!(audio.validate().is_ok());
    }

    #[test]
    fn exclusions_stop_at_the_limit_and_leave_pins_untouched() {
        use kestrel_core::MAX_MIXER_EXCLUSIONS;

        let mut audio = AudioConfiguration::default();
        assert!(AudioPreferenceEdit::Pin("player".to_owned()).apply(&mut audio));
        assert!(AudioPreferenceEdit::ExcludeApplication("player".to_owned()).apply(&mut audio));
        assert!(
            !AudioPreferenceEdit::ExcludeApplication("player".to_owned()).apply(&mut audio),
            "already excluded"
        );
        assert!(audio.mixer_favorites.contains(&"player".to_owned()));
        for index in 1..MAX_MIXER_EXCLUSIONS {
            assert!(
                AudioPreferenceEdit::ExcludeApplication(format!("app-{index}")).apply(&mut audio)
            );
        }
        assert!(!AudioPreferenceEdit::ExcludeApplication("one-more".to_owned()).apply(&mut audio));
        assert_eq!(audio.excluded_apps.len(), MAX_MIXER_EXCLUSIONS);
        assert_eq!(audio.mixer_favorites, ["player"], "the saved pin is kept");
        assert!(audio.validate().is_ok());
        assert!(AudioPreferenceEdit::IncludeApplication("player".to_owned()).apply(&mut audio));
        assert!(!audio.excluded_apps.contains(&"player".to_owned()));
        assert_eq!(audio.mixer_favorites, ["player"]);
        assert!(
            !AudioPreferenceEdit::IncludeApplication("player".to_owned()).apply(&mut audio),
            "removing an absent exclusion is a no-op"
        );
        assert!(!AudioPreferenceEdit::ExcludeApplication(String::new()).apply(&mut audio));
    }
}
