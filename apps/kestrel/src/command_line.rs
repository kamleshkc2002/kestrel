//! Command-line entry points: `kestrel --command <id>` forwards one stable,
//! typed action to the running instance, so any desktop's keybinding settings
//! can trigger Kestrel actions.

use std::{ffi::OsString, fmt};

use kestrel_core::{KeepAwakeDuration, MAX_SHORTCUT_COMMAND_CHARS};
use kestrel_platform::{
    applications::FEATURE_ID as COMMAND_BAR_ID,
    audio::{FEATURE_ID as AUDIO_MIXER_ID, MICROPHONE_FEATURE_ID},
    capture::{CaptureMode, FEATURE_ID as CAPTURE_ID},
    clipboard::FEATURE_ID as CLIPBOARD_HISTORY_ID,
    quick_toggles::{ALL_QUICK_TOGGLES, KEEP_AWAKE_ID, QuickToggleId},
    screen_tools::ScreenTool,
    speed_test::FEATURE_ID as SPEED_TEST_ID,
};
use kestrel_services::{
    audio::{AudioCommand, AudioCycleDirection},
    clipboard::ClipboardCommand as ClipboardServiceCommand,
    microphone::MicrophoneCommand,
};

use crate::{
    ApplicationCommand, CaptureCommand, ClipboardCommand, DesktopEntryCommand, FeaturePreset,
    FeaturesCommand, FocusTarget, KeepAwakeCommand, RecordingCommand, RecordingRequest,
    ScreenToolRequest, ScreenToolsCommand, ShelfCommand, SpeedTestCommand, WINDOW_SWITCHER_ID,
};

const TOGGLE_PREFIX: &str = "toggle.";
const KEEP_AWAKE_START_PREFIX: &str = "keep-awake.start-";
const KEEP_AWAKE_STOP_ID: &str = "keep-awake.stop";

/// Hidden query for the recovery checks. It is not listed and cannot be bound
/// or added to favorites.
pub const DIAGNOSTICS_COMMAND_ID: &str = "diagnostics.dump-state";

/// One action a command line can trigger, identified by a stable ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandLineAction {
    ShowWindow,
    OpenCommandBar,
    OpenQuickPanel,
    OpenWindowSwitcher,
    OpenWindowSwitcherAll,
    QuickPaste,
    ScratchpadOpen,
    ShelfOpen,
    ShelfPage,
    ShelfClear,
    ShelfAddClipboard,
    ProcessesOpen,
    RefreshCapabilities,
    Quit,
    NextOutput,
    PreviousOutput,
    NextOutputPort,
    ToggleMicrophoneMute,
    MuteMicrophone,
    UnmuteMicrophone,
    StartSpeedTest,
    CancelSpeedTest,
    CaptureScreenshot,
    CaptureScreen,
    CaptureEditLast,
    ScreenTool(ScreenTool),
    RecordingStart,
    RecordingStop,
    WipeClipboard,
    ClearClipboardSelection,
    AddDesktopEntry,
    RemoveDesktopEntry,
    ApplyPreset(FeaturePreset),
    UndoPreset,
    QuickToggle(QuickToggleId),
    StartKeepAwake(KeepAwakeDuration),
    StopKeepAwake,
}

const FIXED_ACTIONS: [CommandLineAction; 46] = [
    CommandLineAction::ShowWindow,
    CommandLineAction::OpenCommandBar,
    CommandLineAction::OpenQuickPanel,
    CommandLineAction::OpenWindowSwitcher,
    CommandLineAction::OpenWindowSwitcherAll,
    CommandLineAction::QuickPaste,
    CommandLineAction::ProcessesOpen,
    CommandLineAction::ScratchpadOpen,
    CommandLineAction::ShelfOpen,
    CommandLineAction::ShelfPage,
    CommandLineAction::ShelfClear,
    CommandLineAction::ShelfAddClipboard,
    CommandLineAction::RefreshCapabilities,
    CommandLineAction::Quit,
    CommandLineAction::NextOutput,
    CommandLineAction::PreviousOutput,
    CommandLineAction::NextOutputPort,
    CommandLineAction::ToggleMicrophoneMute,
    CommandLineAction::MuteMicrophone,
    CommandLineAction::UnmuteMicrophone,
    CommandLineAction::StartSpeedTest,
    CommandLineAction::CancelSpeedTest,
    CommandLineAction::CaptureScreenshot,
    CommandLineAction::CaptureScreen,
    CommandLineAction::CaptureEditLast,
    CommandLineAction::ScreenTool(ScreenTool::Text),
    CommandLineAction::ScreenTool(ScreenTool::Qr),
    CommandLineAction::ScreenTool(ScreenTool::Color),
    CommandLineAction::RecordingStart,
    CommandLineAction::RecordingStop,
    CommandLineAction::WipeClipboard,
    CommandLineAction::ClearClipboardSelection,
    CommandLineAction::AddDesktopEntry,
    CommandLineAction::RemoveDesktopEntry,
    CommandLineAction::ApplyPreset(FeaturePreset::Essentials),
    CommandLineAction::ApplyPreset(FeaturePreset::Balanced),
    CommandLineAction::ApplyPreset(FeaturePreset::Everything),
    CommandLineAction::UndoPreset,
    CommandLineAction::StartKeepAwake(KeepAwakeDuration::UntilStopped),
    CommandLineAction::StartKeepAwake(KeepAwakeDuration::For(std::time::Duration::from_secs(
        15 * 60,
    ))),
    CommandLineAction::StartKeepAwake(KeepAwakeDuration::For(std::time::Duration::from_secs(
        30 * 60,
    ))),
    CommandLineAction::StartKeepAwake(KeepAwakeDuration::For(std::time::Duration::from_secs(
        60 * 60,
    ))),
    CommandLineAction::StartKeepAwake(KeepAwakeDuration::For(std::time::Duration::from_secs(
        2 * 60 * 60,
    ))),
    CommandLineAction::StartKeepAwake(KeepAwakeDuration::For(std::time::Duration::from_secs(
        4 * 60 * 60,
    ))),
    CommandLineAction::StartKeepAwake(KeepAwakeDuration::For(std::time::Duration::from_secs(
        8 * 60 * 60,
    ))),
    CommandLineAction::StopKeepAwake,
];

impl CommandLineAction {
    /// Every action in a stable order, one per quick toggle.
    pub fn all() -> Vec<Self> {
        FIXED_ACTIONS
            .into_iter()
            .chain(ALL_QUICK_TOGGLES.into_iter().map(Self::QuickToggle))
            .collect()
    }

    /// The stable ID used on the command line and in keybinding settings.
    pub fn id(self) -> String {
        let fixed = match self {
            Self::ShowWindow => "window.show",
            Self::OpenCommandBar => "command-bar.open",
            Self::OpenQuickPanel => "quick-panel.open",
            Self::OpenWindowSwitcher => "windows.switcher",
            Self::OpenWindowSwitcherAll => "windows.switcher.all",
            Self::QuickPaste => "clipboard.quick-paste",
            Self::ProcessesOpen => "processes.open",
            Self::ScratchpadOpen => "scratchpad.open",
            Self::ShelfOpen => "shelf.open",
            Self::ShelfPage => "shelf.page",
            Self::ShelfClear => "shelf.clear",
            Self::ShelfAddClipboard => "shelf.add-clipboard",
            Self::RefreshCapabilities => "capabilities.refresh",
            Self::Quit => "app.quit",
            Self::NextOutput => "audio.output-next",
            Self::PreviousOutput => "audio.output-previous",
            Self::NextOutputPort => "audio.output-port-next",
            Self::ToggleMicrophoneMute => "microphone.toggle-mute",
            Self::MuteMicrophone => "microphone.mute",
            Self::UnmuteMicrophone => "microphone.unmute",
            Self::StartSpeedTest => "speed-test.start",
            Self::CancelSpeedTest => "speed-test.cancel",
            Self::CaptureScreenshot => "capture.screenshot",
            Self::CaptureScreen => "capture.screen",
            Self::CaptureEditLast => "capture.edit-last",
            Self::ScreenTool(tool) => tool.feature_id(),
            Self::RecordingStart => "recording.start",
            Self::RecordingStop => "recording.stop",
            Self::WipeClipboard => "clipboard.wipe",
            Self::ClearClipboardSelection => "clipboard.clear-selection",
            Self::AddDesktopEntry => "desktop-entry.add",
            Self::RemoveDesktopEntry => "desktop-entry.remove",
            Self::ApplyPreset(FeaturePreset::Essentials) => "preset.essentials",
            Self::ApplyPreset(FeaturePreset::Balanced) => "preset.balanced",
            Self::ApplyPreset(FeaturePreset::Everything) => "preset.everything",
            Self::UndoPreset => "preset.undo",
            Self::StartKeepAwake(duration) => {
                return format!("{KEEP_AWAKE_START_PREFIX}{}", duration.command_suffix());
            }
            Self::StopKeepAwake => return KEEP_AWAKE_STOP_ID.to_owned(),
            Self::QuickToggle(toggle) => return format!("{TOGGLE_PREFIX}{}", toggle.feature_id()),
        };
        fixed.to_owned()
    }

    pub fn description(self) -> String {
        match self {
            Self::ShowWindow => "Open the Kestrel window".to_owned(),
            Self::OpenCommandBar => "Open the command bar".to_owned(),
            Self::OpenQuickPanel => "Open the quick panel".to_owned(),
            Self::OpenWindowSwitcher => "Open the window switcher".to_owned(),
            Self::OpenWindowSwitcherAll => "Open the window switcher (all windows)".to_owned(),
            Self::QuickPaste => "Search clipboard history to copy an entry".to_owned(),
            Self::ProcessesOpen => "Open the process inspector".to_owned(),
            Self::ScratchpadOpen => "Open the scratchpad editor".to_owned(),
            Self::ShelfOpen => "Open the floating shelf".to_owned(),
            Self::ShelfPage => "Show the Shelf page".to_owned(),
            Self::ShelfClear => "Remove every unpinned shelf entry".to_owned(),
            Self::ShelfAddClipboard => "Add the clipboard to the shelf".to_owned(),
            Self::RefreshCapabilities => "Re-run capability probes".to_owned(),
            Self::Quit => "Quit Kestrel".to_owned(),
            Self::NextOutput => "Switch to the next audio output".to_owned(),
            Self::PreviousOutput => "Switch to the previous audio output".to_owned(),
            Self::NextOutputPort => "Switch the default output to its next port".to_owned(),
            Self::ToggleMicrophoneMute => "Mute or unmute every microphone input".to_owned(),
            Self::MuteMicrophone => "Mute every microphone input".to_owned(),
            Self::UnmuteMicrophone => "Unmute every microphone input".to_owned(),
            Self::StartSpeedTest => "Start a network speed test".to_owned(),
            Self::CancelSpeedTest => "Cancel the running speed test".to_owned(),
            Self::CaptureScreenshot => {
                "Take a screenshot (area, window, or the desktop's dialog)".to_owned()
            }
            Self::CaptureScreen => "Capture the whole screen".to_owned(),
            Self::CaptureEditLast => "Edit the most recent screenshot".to_owned(),
            Self::ScreenTool(ScreenTool::Text) => "Read text from part of the screen".to_owned(),
            Self::ScreenTool(ScreenTool::Qr) => "Read a QR code from the screen".to_owned(),
            Self::ScreenTool(ScreenTool::Color) => "Pick a color from the screen".to_owned(),
            Self::RecordingStart => "Start a screen recording".to_owned(),
            Self::RecordingStop => "Stop the current screen recording".to_owned(),
            Self::WipeClipboard => "Wipe clipboard history".to_owned(),
            Self::ClearClipboardSelection => "Clear the live clipboard selection".to_owned(),
            Self::AddDesktopEntry => "Add Kestrel to the applications menu".to_owned(),
            Self::RemoveDesktopEntry => "Remove Kestrel from the applications menu".to_owned(),
            Self::ApplyPreset(preset) => format!("Apply the {} preset", preset.label()),
            Self::UndoPreset => "Undo the last preset".to_owned(),
            Self::StartKeepAwake(KeepAwakeDuration::UntilStopped) => {
                "Keep awake until turned off".to_owned()
            }
            Self::StartKeepAwake(duration) => {
                format!("Keep awake for {}", duration.label())
            }
            Self::StopKeepAwake => "Stop keeping awake".to_owned(),
            Self::QuickToggle(toggle) => format!("Toggle {}", toggle.label()),
        }
    }

    /// Whether a primary instance presents the window for this action.
    pub fn starts_kestrel(self) -> bool {
        !matches!(self, Self::Quit)
    }

    pub fn parse(id: &str) -> Result<Self, CommandLineError> {
        let well_formed = !id.is_empty()
            && id.len() <= MAX_SHORTCUT_COMMAND_CHARS
            && id.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b".-_".contains(&byte)
            });
        if !well_formed {
            return Err(CommandLineError::MalformedCommandId(bounded(id)));
        }
        if let Some(feature_id) = id.strip_prefix(TOGGLE_PREFIX) {
            return ALL_QUICK_TOGGLES
                .into_iter()
                .find(|toggle| toggle.feature_id() == feature_id)
                .map(Self::QuickToggle)
                .ok_or_else(|| CommandLineError::UnknownCommand(id.to_owned()));
        }
        if let Some(suffix) = id.strip_prefix(KEEP_AWAKE_START_PREFIX) {
            return KeepAwakeDuration::parse_command_suffix(suffix)
                .map(Self::StartKeepAwake)
                .ok_or_else(|| CommandLineError::InvalidKeepAwakeDuration(suffix.to_owned()));
        }
        if id == KEEP_AWAKE_STOP_ID {
            return Ok(Self::StopKeepAwake);
        }
        FIXED_ACTIONS
            .into_iter()
            .find(|action| action.id() == id)
            .ok_or_else(|| CommandLineError::UnknownCommand(id.to_owned()))
    }

    /// The feature that must be running for this action to do anything.
    pub fn required_feature(self) -> Option<&'static str> {
        match self {
            Self::ShowWindow
            | Self::RefreshCapabilities
            | Self::Quit
            | Self::AddDesktopEntry
            | Self::RemoveDesktopEntry
            | Self::ApplyPreset(_)
            | Self::UndoPreset => None,
            Self::OpenQuickPanel => None,
            Self::OpenCommandBar => Some(COMMAND_BAR_ID),
            Self::OpenWindowSwitcher | Self::OpenWindowSwitcherAll => Some(WINDOW_SWITCHER_ID),
            Self::ProcessesOpen => Some(kestrel_platform::processes::FEATURE_ID),
            Self::QuickPaste | Self::WipeClipboard | Self::ClearClipboardSelection => {
                Some(CLIPBOARD_HISTORY_ID)
            }
            Self::ScratchpadOpen => Some("notes.scratchpad"),
            Self::ShelfOpen | Self::ShelfPage | Self::ShelfClear | Self::ShelfAddClipboard => {
                Some("files.shelf")
            }
            Self::NextOutput | Self::PreviousOutput | Self::NextOutputPort => Some(AUDIO_MIXER_ID),
            Self::ToggleMicrophoneMute | Self::MuteMicrophone | Self::UnmuteMicrophone => {
                Some(MICROPHONE_FEATURE_ID)
            }
            Self::StartSpeedTest | Self::CancelSpeedTest => Some(SPEED_TEST_ID),
            Self::CaptureScreenshot | Self::CaptureScreen | Self::CaptureEditLast => {
                Some(CAPTURE_ID)
            }
            Self::ScreenTool(tool) => Some(tool.feature_id()),
            Self::RecordingStart | Self::RecordingStop => {
                Some(kestrel_platform::recording::FEATURE_ID)
            }
            Self::StartKeepAwake(_) | Self::StopKeepAwake => Some(KEEP_AWAKE_ID),
            Self::QuickToggle(toggle) => Some(toggle.feature_id()),
        }
    }

    /// The application command the running instance executes.
    pub fn to_command(self) -> ApplicationCommand {
        match self {
            Self::ShowWindow => ApplicationCommand::PresentWindow,
            Self::OpenCommandBar => ApplicationCommand::Focus(FocusTarget::CommandBar),
            Self::OpenQuickPanel => ApplicationCommand::Focus(FocusTarget::QuickPanel),
            Self::OpenWindowSwitcher => ApplicationCommand::Focus(FocusTarget::WindowSwitcher),
            Self::OpenWindowSwitcherAll => {
                ApplicationCommand::Focus(FocusTarget::WindowSwitcherAll)
            }
            Self::ProcessesOpen => ApplicationCommand::Focus(FocusTarget::Processes),
            Self::ScratchpadOpen => ApplicationCommand::Focus(FocusTarget::Scratchpad),
            Self::ShelfOpen => ApplicationCommand::Focus(FocusTarget::ShelfFloat),
            Self::ShelfPage => ApplicationCommand::Focus(FocusTarget::Shelf),
            Self::ShelfClear => ApplicationCommand::Shelf(ShelfCommand::Clear {
                include_pinned: false,
            }),
            Self::ShelfAddClipboard => ApplicationCommand::Shelf(ShelfCommand::AddClipboard),
            Self::QuickPaste => ApplicationCommand::Focus(FocusTarget::Clipboard),
            Self::RefreshCapabilities => ApplicationCommand::RefreshCapabilities,
            Self::Quit => ApplicationCommand::Quit,
            Self::NextOutput => ApplicationCommand::Audio(AudioCommand::CycleOutput {
                direction: AudioCycleDirection::Next,
            }),
            Self::PreviousOutput => ApplicationCommand::Audio(AudioCommand::CycleOutput {
                direction: AudioCycleDirection::Previous,
            }),
            Self::NextOutputPort => ApplicationCommand::Audio(AudioCommand::CycleOutputPort),
            Self::ToggleMicrophoneMute => {
                ApplicationCommand::Microphone(MicrophoneCommand::ToggleMute)
            }
            Self::MuteMicrophone => {
                ApplicationCommand::Microphone(MicrophoneCommand::SetMuted(true))
            }
            Self::UnmuteMicrophone => {
                ApplicationCommand::Microphone(MicrophoneCommand::SetMuted(false))
            }
            Self::StartSpeedTest => ApplicationCommand::SpeedTest(SpeedTestCommand::Start),
            Self::CancelSpeedTest => ApplicationCommand::SpeedTest(SpeedTestCommand::Cancel),
            Self::CaptureScreenshot => ApplicationCommand::Capture(CaptureCommand::Begin(None)),
            Self::CaptureScreen => {
                ApplicationCommand::Capture(CaptureCommand::Begin(Some(CaptureMode::Screen)))
            }
            Self::CaptureEditLast => ApplicationCommand::Capture(CaptureCommand::EditLatest),
            Self::ScreenTool(tool) => ApplicationCommand::ScreenTools(ScreenToolsCommand::Request(
                ScreenToolRequest::Begin(tool),
            )),
            Self::RecordingStart => ApplicationCommand::Recording(RecordingCommand::Request(
                RecordingRequest::StartDefault,
            )),
            Self::RecordingStop => {
                ApplicationCommand::Recording(RecordingCommand::Request(RecordingRequest::Stop))
            }
            Self::WipeClipboard => ApplicationCommand::Clipboard(ClipboardCommand::History(
                ClipboardServiceCommand::Wipe,
            )),
            Self::ClearClipboardSelection => ApplicationCommand::Clipboard(
                ClipboardCommand::History(ClipboardServiceCommand::ClearSelection),
            ),
            Self::AddDesktopEntry => ApplicationCommand::DesktopEntry(DesktopEntryCommand::Add),
            Self::RemoveDesktopEntry => {
                ApplicationCommand::DesktopEntry(DesktopEntryCommand::Remove)
            }
            Self::ApplyPreset(preset) => {
                ApplicationCommand::Features(FeaturesCommand::ApplyPreset(preset))
            }
            Self::UndoPreset => ApplicationCommand::Features(FeaturesCommand::UndoPreset),
            Self::StartKeepAwake(duration) => {
                ApplicationCommand::KeepAwake(KeepAwakeCommand::Start(duration))
            }
            Self::StopKeepAwake => ApplicationCommand::KeepAwake(KeepAwakeCommand::Stop),
            Self::QuickToggle(toggle) => {
                ApplicationCommand::Features(FeaturesCommand::FlipQuickToggle(toggle))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invocation {
    Present,
    Run(CommandLineAction),
    /// Print lifecycle and capability state for every feature.
    DumpDiagnostics,
    ListCommands,
    Help,
    Version,
    /// Lists Kestrel's files without removing them, even with no window.
    UninstallPreview,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandLineError {
    UnknownCommand(String),
    /// Empty, overlong, or outside `[a-z0-9._-]`; shown truncated and escaped.
    MalformedCommandId(String),
    /// A `keep-awake.start-` ID whose length is malformed or outside 1m–24h.
    InvalidKeepAwakeDuration(String),
    MissingCommandId,
    /// `--after-exit` was given without a process ID.
    MissingAfterExitPid,
    /// The hand-off PID is not a positive integer; shown truncated and escaped.
    InvalidAfterExitPid(String),
    UnexpectedArgument(String),
}

impl CommandLineError {
    pub const EXIT_STATUS: u8 = 2;
}

impl fmt::Display for CommandLineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownCommand(id) => write!(
                formatter,
                "unknown command \"{id}\"; run `kestrel --list-commands` for the supported IDs"
            ),
            Self::MalformedCommandId(id) => write!(
                formatter,
                "malformed command ID \"{id}\"; IDs use lowercase letters, digits, '.', '-', \
                 and '_' and are at most {MAX_SHORTCUT_COMMAND_CHARS} characters"
            ),
            Self::InvalidKeepAwakeDuration(_) => formatter.write_str(
                "keep-awake.start needs a length from 1m to 24h, such as \
                 keep-awake.start-90m",
            ),
            Self::MissingCommandId => formatter.write_str("--command needs a command ID"),
            Self::MissingAfterExitPid => {
                formatter.write_str("--after-exit needs the process ID to wait for")
            }
            Self::InvalidAfterExitPid(value) => write!(
                formatter,
                "malformed process ID \"{value}\"; --after-exit needs a positive integer"
            ),
            Self::UnexpectedArgument(argument) => {
                write!(formatter, "unexpected argument \"{}\"", bounded(argument))
            }
        }
    }
}

impl std::error::Error for CommandLineError {}

/// Why a recognized action cannot run in this instance right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandGate {
    /// The feature is turned off.
    Disabled { feature: String },
    /// The system lacks what the feature needs.
    Unavailable {
        feature: String,
        summary: String,
        remediation: Option<String>,
    },
    /// Enabled and supported, yet not running.
    Stopped { feature: String },
}

impl CommandGate {
    pub const fn exit_status(&self) -> u8 {
        match self {
            Self::Disabled { .. } => 3,
            Self::Unavailable { .. } => 4,
            Self::Stopped { .. } => 5,
        }
    }

    /// Rebuilds the gate a forwarded command ended with; the running
    /// instance's window shows the full reason.
    pub fn from_exit_status(status: u8, feature_id: &str) -> Option<Self> {
        let feature = feature_id.to_owned();
        match status {
            3 => Some(Self::Disabled { feature }),
            4 => Some(Self::Unavailable {
                feature,
                summary: "the Kestrel window shows the reason.".to_owned(),
                remediation: None,
            }),
            5 => Some(Self::Stopped { feature }),
            _ => None,
        }
    }
}

impl fmt::Display for CommandGate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled { feature } => write!(
                formatter,
                "{feature} is disabled; enable it in the Feature Hub or apply a preset that \
                 includes it"
            ),
            Self::Unavailable {
                feature,
                summary,
                remediation,
            } => {
                write!(formatter, "{feature} is unavailable: {summary}")?;
                match remediation {
                    Some(remediation) => write!(formatter, " {remediation}"),
                    None => Ok(()),
                }
            }
            Self::Stopped { feature } => write!(
                formatter,
                "{feature} is enabled but not running; run `kestrel --command \
                 capabilities.refresh` or check the Feature Hub"
            ),
        }
    }
}

/// Truncates and escapes echoed input so diagnostics stay bounded and printable.
fn bounded(value: &str) -> String {
    value
        .chars()
        .take(MAX_SHORTCUT_COMMAND_CHARS)
        .flat_map(char::escape_default)
        .collect()
}

/// The restart hand-off's internal flag; it is stripped before GApplication
/// sees the arguments.
pub const AFTER_EXIT_FLAG: &str = "--after-exit";

/// Removes `--after-exit <pid>` and returns the process to wait for. The
/// replaced instance passes its own PID, so the new launch registers only
/// after the old one leaves the session bus.
pub fn take_after_exit(arguments: &mut Vec<OsString>) -> Result<Option<u32>, CommandLineError> {
    let Some(index) = arguments
        .iter()
        .position(|argument| argument.as_os_str() == std::ffi::OsStr::new(AFTER_EXIT_FLAG))
    else {
        return Ok(None);
    };
    let value = arguments
        .get(index + 1)
        .cloned()
        .ok_or(CommandLineError::MissingAfterExitPid)?;
    let pid = value
        .to_str()
        .and_then(|text| text.parse::<u32>().ok())
        .filter(|pid| *pid > 0)
        .ok_or_else(|| CommandLineError::InvalidAfterExitPid(bounded(&value.to_string_lossy())))?;
    arguments.drain(index..index + 2);
    Ok(Some(pid))
}

/// Parses the arguments after the program name.
pub fn parse_arguments(arguments: &[OsString]) -> Result<Invocation, CommandLineError> {
    let arguments = arguments
        .iter()
        .map(|argument| argument.to_string_lossy())
        .collect::<Vec<_>>();
    match arguments
        .iter()
        .map(|argument| argument.as_ref())
        .collect::<Vec<&str>>()
        .as_slice()
    {
        [] => Ok(Invocation::Present),
        ["--help" | "-h"] => Ok(Invocation::Help),
        ["--version" | "-V"] => Ok(Invocation::Version),
        ["--list-commands"] => Ok(Invocation::ListCommands),
        ["--uninstall-preview"] => Ok(Invocation::UninstallPreview),
        ["--command"] => Err(CommandLineError::MissingCommandId),
        ["--command", id] => parse_command(id),
        [single] if single.starts_with("--command=") => {
            let id = &single["--command=".len()..];
            if id.is_empty() {
                return Err(CommandLineError::MissingCommandId);
            }
            parse_command(id)
        }
        [first, ..] => Err(CommandLineError::UnexpectedArgument((*first).to_owned())),
    }
}

/// Diagnostics is a command-line query, not an action shortcuts can run.
fn parse_command(id: &str) -> Result<Invocation, CommandLineError> {
    if id == DIAGNOSTICS_COMMAND_ID {
        return Ok(Invocation::DumpDiagnostics);
    }
    CommandLineAction::parse(id).map(Invocation::Run)
}

/// Usage text for `--help`.
pub fn usage() -> String {
    "Usage:\n  kestrel                     Open the Kestrel window\n  kestrel --command <id>      \
     Run one action in the running instance\n  kestrel --list-commands     List command IDs\n  \
     kestrel --uninstall-preview\n                              List Kestrel's files without \
     removing them\n  kestrel --version           Print the version\n"
        .to_owned()
}

/// The `--list-commands` table: one `id<TAB>description` line per action.
pub fn command_list() -> String {
    CommandLineAction::all()
        .into_iter()
        .map(|action| format!("{}\t{}\n", action.id(), action.description()))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, ffi::OsString, time::Duration};

    use kestrel_core::KeepAwakeDuration;
    use kestrel_platform::quick_toggles::QuickToggleId;
    use kestrel_services::audio::AudioCommand;

    use super::{
        CommandGate, CommandLineAction, CommandLineError, Invocation, command_list,
        parse_arguments, take_after_exit,
    };
    use crate::FocusTarget;
    use crate::{
        ApplicationCommand, FeaturePreset, FeaturesCommand, KeepAwakeCommand, ShelfCommand,
    };

    fn arguments(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn every_listed_id_parses_back_to_its_action() {
        let actions = CommandLineAction::all();
        let ids = actions.iter().map(|action| action.id()).collect::<Vec<_>>();

        assert_eq!(
            ids.iter().collect::<HashSet<_>>().len(),
            ids.len(),
            "IDs are unique"
        );
        for &action in &actions {
            assert_eq!(CommandLineAction::parse(&action.id()), Ok(action));
            assert_eq!(
                action.starts_kestrel(),
                action != CommandLineAction::Quit,
                "{}",
                action.id()
            );
        }
    }

    #[test]
    fn stable_ids_map_to_their_commands() {
        assert_eq!(
            parse_arguments(&arguments(&["--command", "microphone.toggle-mute"])),
            Ok(Invocation::Run(CommandLineAction::ToggleMicrophoneMute))
        );
        assert_eq!(
            CommandLineAction::parse("audio.output-port-next").map(CommandLineAction::to_command),
            Ok(ApplicationCommand::Audio(AudioCommand::CycleOutputPort)),
            "the port cycle keeps its stable ID"
        );
        assert_eq!(
            CommandLineAction::parse("preset.balanced").map(CommandLineAction::to_command),
            Ok(ApplicationCommand::Features(FeaturesCommand::ApplyPreset(
                FeaturePreset::Balanced
            )))
        );
        assert_eq!(
            CommandLineAction::parse("keep-awake.start-30m").map(CommandLineAction::to_command),
            Ok(ApplicationCommand::KeepAwake(KeepAwakeCommand::Start(
                KeepAwakeDuration::For(Duration::from_secs(30 * 60))
            )))
        );
        assert_eq!(
            CommandLineAction::parse("keep-awake.start-90m"),
            Ok(CommandLineAction::StartKeepAwake(KeepAwakeDuration::For(
                Duration::from_secs(90 * 60)
            ))),
            "a custom length survives the round trip"
        );
        assert_eq!(
            parse_arguments(&arguments(&["--command", "keep-awake.stop"])),
            Ok(Invocation::Run(CommandLineAction::StopKeepAwake))
        );
        assert_eq!(
            CommandLineAction::parse("keep-awake.stop").map(CommandLineAction::to_command),
            Ok(ApplicationCommand::KeepAwake(KeepAwakeCommand::Stop))
        );
        assert_eq!(
            CommandLineAction::parse("shelf.open").map(CommandLineAction::to_command),
            Ok(ApplicationCommand::Focus(FocusTarget::ShelfFloat))
        );
        assert_eq!(
            CommandLineAction::parse("shelf.page").map(CommandLineAction::to_command),
            Ok(ApplicationCommand::Focus(FocusTarget::Shelf))
        );
        assert_eq!(
            CommandLineAction::parse("shelf.clear").map(CommandLineAction::to_command),
            Ok(ApplicationCommand::Shelf(ShelfCommand::Clear {
                include_pinned: false
            }))
        );
        assert_eq!(
            CommandLineAction::parse("shelf.add-clipboard").map(CommandLineAction::to_command),
            Ok(ApplicationCommand::Shelf(ShelfCommand::AddClipboard))
        );
        assert_eq!(
            CommandLineAction::parse("keep-awake.start-25h"),
            Err(CommandLineError::InvalidKeepAwakeDuration("25h".to_owned()))
        );
        assert_eq!(
            parse_arguments(&arguments(&["--command=toggle.power.keep-awake"])).map(|invocation| {
                match invocation {
                    Invocation::Run(action) => action.to_command(),
                    other => panic!("unexpected {other:?}"),
                }
            }),
            Ok(ApplicationCommand::Features(
                FeaturesCommand::FlipQuickToggle(QuickToggleId::KeepAwake)
            ))
        );
    }

    #[test]
    fn the_switcher_all_action_is_listed_parsed_and_gated_by_the_switcher() {
        let action = CommandLineAction::parse("windows.switcher.all").expect("known command");
        assert_eq!(action, CommandLineAction::OpenWindowSwitcherAll);
        assert_eq!(action.required_feature(), Some(crate::WINDOW_SWITCHER_ID));
        assert_eq!(
            action.to_command(),
            ApplicationCommand::Focus(FocusTarget::WindowSwitcherAll)
        );
        assert!(
            command_list().contains("windows.switcher.all\tOpen the window switcher (all windows)")
        );
        assert!(command_list().contains("windows.switcher\tOpen the window switcher\n"));
        assert_eq!(
            parse_arguments(&arguments(&["--command", "windows.switcher.all"])),
            Ok(Invocation::Run(CommandLineAction::OpenWindowSwitcherAll))
        );
    }

    #[test]
    fn diagnostics_is_a_hidden_query_not_a_shortcut_action() {
        assert_eq!(
            parse_arguments(&arguments(&["--command", "diagnostics.dump-state"])),
            Ok(Invocation::DumpDiagnostics)
        );
        assert_eq!(
            parse_arguments(&arguments(&["--command=diagnostics.dump-state"])),
            Ok(Invocation::DumpDiagnostics)
        );
        assert_eq!(
            CommandLineAction::parse("diagnostics.dump-state"),
            Err(CommandLineError::UnknownCommand(
                "diagnostics.dump-state".to_owned()
            )),
            "shortcuts and favorites cannot run the diagnostics query"
        );
        assert!(
            !command_list().contains("diagnostics.dump-state"),
            "--list-commands stays a user-facing table"
        );
    }

    #[test]
    fn invalid_invocations_are_rejected_with_a_reason() {
        assert_eq!(
            parse_arguments(&arguments(&["--command", "microphone.explode"])),
            Err(CommandLineError::UnknownCommand(
                "microphone.explode".to_owned()
            ))
        );
        assert_eq!(
            parse_arguments(&arguments(&["--command", "toggle.radio.unknown"])),
            Err(CommandLineError::UnknownCommand(
                "toggle.radio.unknown".to_owned()
            ))
        );
        assert_eq!(
            parse_arguments(&arguments(&["--command", "keep-awake.start-1441m"])),
            Err(CommandLineError::InvalidKeepAwakeDuration(
                "1441m".to_owned()
            )),
            "an excessive duration names the allowed range instead of being unknown"
        );
        assert_eq!(
            parse_arguments(&arguments(&["--command"])),
            Err(CommandLineError::MissingCommandId)
        );
        assert_eq!(
            parse_arguments(&arguments(&["--command="])),
            Err(CommandLineError::MissingCommandId)
        );
        assert_eq!(
            parse_arguments(&arguments(&["--frobnicate"])),
            Err(CommandLineError::UnexpectedArgument(
                "--frobnicate".to_owned()
            ))
        );
        assert_eq!(
            parse_arguments(&arguments(&["--command", "window.show", "extra"])),
            Err(CommandLineError::UnexpectedArgument("--command".to_owned()))
        );
    }

    #[test]
    fn no_arguments_open_the_window_and_flags_select_local_output() {
        assert_eq!(parse_arguments(&[]), Ok(Invocation::Present));
        assert_eq!(
            parse_arguments(&arguments(&["--list-commands"])),
            Ok(Invocation::ListCommands)
        );
        assert_eq!(
            parse_arguments(&arguments(&["--uninstall-preview"])),
            Ok(Invocation::UninstallPreview)
        );
        assert!(
            matches!(
                CommandLineAction::parse("--uninstall-preview"),
                Err(CommandLineError::UnknownCommand(_))
            ),
            "--uninstall-preview is an app flag, not a --command ID"
        );
        assert_eq!(parse_arguments(&arguments(&["-h"])), Ok(Invocation::Help));
        assert_eq!(
            parse_arguments(&arguments(&["--version"])),
            Ok(Invocation::Version)
        );
    }

    #[test]
    fn entry_point_ids_focus_their_controls() {
        for (id, expected) in [
            (
                "command-bar.open",
                ApplicationCommand::Focus(FocusTarget::CommandBar),
            ),
            (
                "clipboard.quick-paste",
                ApplicationCommand::Focus(FocusTarget::Clipboard),
            ),
            (
                "quick-panel.open",
                ApplicationCommand::Focus(FocusTarget::QuickPanel),
            ),
            (
                "windows.switcher",
                ApplicationCommand::Focus(FocusTarget::WindowSwitcher),
            ),
            (
                "windows.switcher.all",
                ApplicationCommand::Focus(FocusTarget::WindowSwitcherAll),
            ),
        ] {
            assert_eq!(
                CommandLineAction::parse(id).map(CommandLineAction::to_command),
                Ok(expected),
                "{id}"
            );
        }
    }

    #[test]
    fn malformed_ids_are_distinct_from_unknown_ones_and_echo_bounded() {
        let long = "a".repeat(200);
        let Err(CommandLineError::MalformedCommandId(echoed)) = CommandLineAction::parse(&long)
        else {
            panic!("an overlong ID is malformed");
        };
        assert_eq!(echoed.len(), kestrel_core::MAX_SHORTCUT_COMMAND_CHARS);
        assert!(matches!(
            CommandLineAction::parse("Window.Show"),
            Err(CommandLineError::MalformedCommandId(_))
        ));
        assert_eq!(
            CommandLineAction::parse("window\x1b[2J"),
            Err(CommandLineError::MalformedCommandId(
                "window\\u{1b}[2J".to_owned()
            )),
            "control characters are escaped before they reach a terminal"
        );
        assert!(matches!(
            CommandLineAction::parse("window.hide"),
            Err(CommandLineError::UnknownCommand(_))
        ));
    }

    #[test]
    fn gates_have_distinct_exit_statuses_that_round_trip() {
        let gates = [
            CommandGate::Disabled {
                feature: "clipboard.history".to_owned(),
            },
            CommandGate::Unavailable {
                feature: "clipboard.history".to_owned(),
                summary: "no selection owner".to_owned(),
                remediation: None,
            },
            CommandGate::Stopped {
                feature: "clipboard.history".to_owned(),
            },
        ];
        let statuses = gates
            .iter()
            .map(CommandGate::exit_status)
            .collect::<HashSet<_>>();
        assert_eq!(statuses.len(), gates.len());
        assert!(!statuses.contains(&0) && !statuses.contains(&CommandLineError::EXIT_STATUS));
        for gate in &gates {
            let rebuilt = CommandGate::from_exit_status(gate.exit_status(), "clipboard.history")
                .expect("every gate status is recognized");
            assert_eq!(rebuilt.exit_status(), gate.exit_status());
        }
        assert_eq!(CommandGate::from_exit_status(0, "clipboard.history"), None);
        assert_eq!(CommandGate::from_exit_status(1, "clipboard.history"), None);
    }

    #[test]
    fn the_after_exit_flag_is_stripped_and_validated() {
        let mut forwarded = arguments(&["--after-exit", "4321", "--command", "app.quit"]);
        assert_eq!(take_after_exit(&mut forwarded), Ok(Some(4321)));
        assert_eq!(forwarded, arguments(&["--command", "app.quit"]));

        let mut none = arguments(&["--command", "app.quit"]);
        assert_eq!(take_after_exit(&mut none), Ok(None));
        assert_eq!(none, arguments(&["--command", "app.quit"]));

        for (case, values) in [
            ("a missing value", vec!["--after-exit"]),
            ("zero", vec!["--after-exit", "0"]),
            ("a negative value", vec!["--after-exit", "-3"]),
            ("a word", vec!["--after-exit", "abc"]),
            ("an empty value", vec!["--after-exit", ""]),
            ("a decimal", vec!["--after-exit", "1.5"]),
        ] {
            let mut forwarded = arguments(&values);
            assert!(
                take_after_exit(&mut forwarded).is_err(),
                "{case} is rejected"
            );
            assert_eq!(CommandLineError::EXIT_STATUS, 2);
        }
    }
}
