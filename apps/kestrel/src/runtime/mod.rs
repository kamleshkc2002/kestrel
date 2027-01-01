//! Application runtime orchestration and feature registry.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use crate::{
    ApplicationCommand, ApplicationViewModel, ConfigurationWarning,
    command_line::{CommandGate, CommandLineAction},
    snippets::{save_snippets, snippet_path},
    status_notifier::{FEATURE_ID as STATUS_NOTIFIER_ID, unavailable_capability},
    view_model::{
        AudioPresentation, AudioViewModel, CameraPresentation, CameraViewModel,
        CapturePresentation, CaptureViewModel, ClipboardPresentation, ClipboardQuery,
        ClipboardViewModel, CommandBarPresentation, CommandBarQuery, KeepAwakeStamp,
        ListenersViewModel, MicrophonePresentation, MicrophoneViewModel, MonitorPresentation,
        MonitorViewModel, ProcessesViewModel, QuickToggleViewModel, RecordingApplicationViewModel,
        RecordingPresentation, RecordingViewModel, ScratchpadPresentation, ScratchpadViewModel,
        ScreenToolGate, ScreenToolsPresentation, ScreenToolsViewModel, ShelfPresentation,
        ShelfViewModel, ShortcutsPresentation, ShortcutsViewModel, SnippetQuery,
        SnippetsPresentation, SpeedTestPresentation, SpeedTestViewModel, TurnOnViewModel,
        UpdatesViewModel, WhatsNewViewModel, WindowSwitcherPresentation, WindowSwitcherViewModel,
    },
    whats_new::{self, Change},
};
use kestrel_core::{
    AlertKind, ApplicationConfiguration, CapabilityEvidence, CapabilityReport, CapabilityStatus,
    CostLevel, FeatureConfigurationSnapshot, FeatureSpec, KeepAwakeDuration, ResourceCost,
    ShelfItem,
};
use kestrel_platform::{
    CapabilityProbe, StaticCapabilityProbe,
    applications::{
        ApplicationEntry, ExternalLauncher, application_directories, launch_desktop_action,
        launch_desktop_entry, scan_applications,
    },
    audio::{
        FEATURE_ID as AUDIO_MIXER_ID, MICROPHONE_FEATURE_ID, MicrophoneProbe, PulseAudioBackend,
    },
    camera::{CameraProbe, FEATURE_ID as CAMERA_ID, V4l2Camera, system_cameras},
    capture::{
        CaptureDetection, CaptureMode, CaptureProvider, FEATURE_ID as CAPTURE_ID,
        PortalColorPicker, backend_for as capture_backend_for,
    },
    clipboard::{
        ArboardClipboardBackend, ClipboardBackend, ClipboardCapabilityProbe,
        FEATURE_ID as CLIPBOARD_HISTORY_ID, LogindPrivacyMonitor, discover_provider,
    },
    global_shortcuts::{
        ActivationSink, FEATURE_ID as GLOBAL_SHORTCUTS_ID, GlobalShortcutsProbe, ShortcutDetection,
        ShortcutRequest, ShortcutStatus, backend_for as shortcut_backend_for,
    },
    keyboard_layout::KeyboardLayoutDetection,
    launcher::{ScriptOutcome, run_script, search_roots},
    processes::{
        FEATURE_ID as PROCESSES_ID, LISTENERS_FEATURE_ID, ListenersProbe, PidfdSignaller,
        ProcessProbe, ProcessSource, ProcfsListeners, ProcfsProcesses, RestartTarget,
        SystemRestarter,
    },
    quick_toggles::{
        ALL_QUICK_TOGGLES, LinuxQuickToggleBackend, QuickToggleCapabilityProbe, QuickToggleError,
        QuickToggleErrorKind, QuickToggleId,
    },
    recording::{
        AudioTrack, FEATURE_ID as RECORDING_ID, HelperTakeEditor, PortalRecordingBackend,
        RecordingDetection, TakeEditor,
    },
    screen_tools::{
        ALL_SCREEN_TOOLS, ColorSource, ScreenTool, TesseractAdapter, color_source,
        screen_tool_capability,
    },
    snippets::{
        ExecutableInsertionBackend, InsertionProvider, SnippetInsertionProbe, SystemClock,
        discover_insertion_provider,
    },
    speed_test::{CurlSpeedTestBackend, FEATURE_ID as SPEED_TEST_ID, SpeedTestProbe},
    system_monitor::{FEATURE_ID as SYSTEM_MONITOR_ID, ProcSysMonitor},
    upower::UPowerPowerSourceWatch,
    windows::{
        WindowBackend, WindowError, WindowErrorKind, WindowHandle, WindowInfo, WindowProvider,
        WindowProviderUnavailable, discover_window_provider, probe_window_backend,
    },
};
/// The shared window provider slot. Background refreshes clone the Arc so
/// they can read the provider without holding the controller state lock;
/// dropping replaces the slot so a stalled worker cannot block teardown.
type WindowProviderSlot = Arc<Mutex<Option<Box<dyn WindowProvider>>>>;

use kestrel_services::{
    FeatureRegistry, RegistryError, ServiceLifecycle, ServiceRegistration,
    alerts::{AlertEngine, AlertEvent, AlertPolicy},
    audio::{
        AudioCommand, AudioCommandResult, AudioMixerService, AudioPolicy, AudioSnapshot,
        DevicePriority,
    },
    camera::{CameraFrameSlot, CameraPreviewService},
    capture::{CaptureId, CapturePolicy, CaptureService, CaptureSnapshot, image::EditPlan},
    clipboard::{
        ClipboardCommand, ClipboardHistoryService, ClipboardMatch, ClipboardPolicy,
        ClipboardPreview, ClipboardServiceError, ClipboardSnapshot,
    },
    command_bar::{
        CommandIndex, CommandItem, CommandRanking, CommandResult, CommandSource, EnabledProviders,
        SearchInput,
    },
    global_shortcuts::GlobalShortcutService,
    keyboard_layout::KeyboardLayoutService,
    microphone::{
        MicrophoneCommand, MicrophoneCommandResult, MicrophoneService, MicrophoneSnapshot,
    },
    paste::PasteObservation,
    processes::{
        ActionOutcome, ConfirmAction, ListenerService, ProcessInventoryService, ProcessPolicy,
        ProcessSnapshot, confirmation_scope, kill, restart, terminate,
    },
    quick_toggles::{QuickToggleCommand, QuickToggleService, QuickToggleSnapshot},
    recording::{RecordingOptions, RecordingPhase, RecordingService},
    scratchpad::{ScratchpadService, ScratchpadSnapshot},
    screen_tools::{
        ScreenToolSource, ScreenToolsService, ScreenToolsSnapshot, Selection, TesseractRecognizer,
        TextRecognizer,
    },
    shelf::ShelfService,
    snippets::{
        InsertionReport, RenderContext, SnippetInsertionOperation, SnippetInsertionService,
        SnippetInsertionStage, SnippetLibrary, SnippetMatch, SnippetPolicy, SnippetServiceError,
    },
    speed_test::{SpeedTestPolicy, SpeedTestService, SpeedTestSnapshot},
    system_monitor::{RefreshOutcome, SystemMonitorService, SystemSnapshot},
    window_switcher::SwitcherSession,
};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeaturePreset {
    Essentials,
    Balanced,
    Everything,
}

impl FeaturePreset {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Essentials => "Essentials",
            Self::Balanced => "Balanced",
            Self::Everything => "Everything",
        }
    }

    /// Whether the preset turns `feature_id` on. Presets choose features to
    /// use; the tray stays as the user left it.
    pub fn enables(self, feature_id: &str) -> bool {
        match self {
            Self::Essentials => matches!(
                feature_id,
                SYSTEM_MONITOR_ID
                    | AUDIO_MIXER_ID
                    | MICROPHONE_FEATURE_ID
                    | kestrel_platform::quick_toggles::KEEP_AWAKE_ID
                    | kestrel_platform::quick_toggles::SCREEN_LOCK_ID
            ),
            Self::Balanced => {
                feature_id != CLIPBOARD_HISTORY_ID && feature_id != GLOBAL_SHORTCUTS_ID
            }
            Self::Everything => true,
        }
    }
}

const COMMAND_SURFACE_ID: &str = "app.command-surface";

const fn cost(idle: CostLevel, interaction: CostLevel, polling: CostLevel) -> ResourceCost {
    ResourceCost::new(idle, interaction, polling)
}

const COMMAND_SURFACE_COST: ResourceCost = cost(CostLevel::None, CostLevel::Low, CostLevel::None);
const TRAY_COST: ResourceCost = cost(CostLevel::Low, CostLevel::Moderate, CostLevel::None);
const fn quick_toggle_cost(id: QuickToggleId) -> ResourceCost {
    match id {
        QuickToggleId::KeepAwake => cost(CostLevel::Low, CostLevel::Low, CostLevel::None),
        QuickToggleId::Appearance
        | QuickToggleId::Brightness
        | QuickToggleId::KeyboardLight
        | QuickToggleId::Bluetooth
        | QuickToggleId::Wifi
        | QuickToggleId::EmptyTrash
        | QuickToggleId::Eject
        | QuickToggleId::HiddenFiles
        | QuickToggleId::DesktopIcons
        | QuickToggleId::ScreenLock => cost(CostLevel::None, CostLevel::Moderate, CostLevel::None),
    }
}

/// Stable feature identifier for the snippet library.
pub const SNIPPETS_ID: &str = "snippets.text";
/// The stable feature identifier for the command bar.
pub const COMMAND_BAR_ID: &str = "commands.bar";
/// Stable feature identifier for the window switcher.
pub const WINDOW_SWITCHER_ID: &str = kestrel_services::window_switcher::FEATURE_ID;
/// Stable feature identifier for the private scratchpad.
pub const SCRATCHPAD_ID: &str = "notes.scratchpad";
/// Stable feature identifier for the staging shelf.
pub const SHELF_ID: &str = "files.shelf";
/// Stable feature identifier for the status overlay.
pub const OVERLAY_ID: &str = "overlay.status";

/// Capabilities only the GTK side can observe, reported to the runtime.
pub struct HostCapabilities {
    pub status_notifier: CapabilityReport,
    /// Whether a top-centre overlay surface can be placed.
    pub overlay: CapabilityReport,
}

/// The window backend probe and provider discovery, replaceable in tests.
pub(super) struct WindowAccess {
    pub(super) probe: Arc<dyn Fn() -> CapabilityReport + Send + Sync>,
    pub(super) discover:
        Arc<dyn Fn() -> Result<Box<dyn WindowProvider>, WindowProviderUnavailable> + Send + Sync>,
}

/// A window provider that always lists the same windows, so a test can drive
/// window features without a desktop session.
struct TestWindowProvider {
    windows: Vec<WindowInfo>,
}

impl WindowProvider for TestWindowProvider {
    fn backend(&self) -> WindowBackend {
        WindowBackend::WlrForeignToplevel
    }

    fn windows(&mut self) -> Result<Vec<WindowInfo>, WindowError> {
        Ok(self.windows.clone())
    }

    fn active_app_id(&mut self) -> Result<Option<String>, WindowError> {
        Ok(self
            .windows
            .iter()
            .find(|window| window.active)
            .and_then(|window| window.app_id.clone()))
    }

    fn activate(&mut self, _: WindowHandle) -> Result<(), WindowError> {
        Ok(())
    }

    fn minimize(&mut self, _: WindowHandle) -> Result<(), WindowError> {
        Err(WindowError {
            kind: WindowErrorKind::Unsupported,
            message: "minimizing is not supported by the test provider".to_owned(),
        })
    }
}

impl WindowAccess {
    fn platform() -> Self {
        let probe: Arc<dyn Fn() -> CapabilityReport + Send + Sync> =
            Arc::new(|| probes::window_switcher_capability(probe_window_backend()));
        let discover: Arc<
            dyn Fn() -> Result<Box<dyn WindowProvider>, WindowProviderUnavailable> + Send + Sync,
        > = Arc::new(discover_window_provider);
        Self { probe, discover }
    }
}

pub struct ApplicationRuntime {
    registry: FeatureRegistry,
    audio_mixer: AudioMixerService<PulseAudioBackend>,
    microphone: MicrophoneService<PulseAudioBackend>,
    speed_test: SpeedTestService<CurlSpeedTestBackend>,
    capture: CaptureService,
    /// Detection shared with capability probes.
    capture_detection: Arc<Mutex<Option<CaptureDetection>>>,
    capture_limits: kestrel_core::CaptureConfiguration,
    /// Whether capture storage is available.
    capture_storage: bool,
    global_shortcuts: GlobalShortcutService,
    /// Known configured bindings.
    shortcut_requests: Vec<ShortcutRequest>,
    shortcut_bindings: Vec<kestrel_core::ShortcutBinding>,
    /// The program that starts this installation, quoted for desktop shortcuts.
    shortcut_command_program: String,
    /// Unknown configured commands.
    shortcut_skipped: Vec<String>,
    /// One registration attempt per running period, so a declined portal
    /// dialog does not reappear on every refresh.
    shortcut_attempted: bool,
    /// Activations are sent as application commands.
    command_sender: Option<async_channel::Sender<ApplicationCommand>>,
    clipboard_history: ClipboardHistoryService,
    /// Why a paste cannot send a keystroke, from provider discovery.
    clipboard_paste_unavailable: Option<String>,
    /// Whether saved pins use the sandbox's Secret portal instead of the
    /// Secret Service keyring.
    clipboard_pin_portal: bool,
    /// Whether the pin key store was connected for saved pins.
    clipboard_pin_store_ready: bool,
    snippet_library: SnippetLibrary,
    snippet_service: SnippetInsertionService<ExecutableInsertionBackend>,
    snippet_policy: SnippetPolicy,
    snippet_insertion: Option<SnippetInsertionOperation>,
    snippet_provider_preference: kestrel_core::SnippetProviderPreference,
    snippet_path: Option<std::path::PathBuf>,
    snippet_warnings: Vec<ConfigurationWarning>,
    /// Read-only clipboard backend.
    session_clipboard: Option<ArboardClipboardBackend>,
    command_index: CommandIndex,
    command_ranking: CommandRanking,
    command_ranking_path: Option<std::path::PathBuf>,
    command_ranking_warnings: Vec<ConfigurationWarning>,
    command_applications: Vec<ApplicationEntry>,
    command_application_items: Vec<CommandItem>,
    command_providers: EnabledProviders,
    command_feature_items: Vec<CommandItem>,
    command_file_roots: Vec<std::path::PathBuf>,
    command_scripts: Vec<kestrel_core::CommandScriptConfiguration>,
    command_max_results: usize,
    command_launcher: Option<ExternalLauncher>,
    window_provider: WindowProviderSlot,
    window_provider_backend: Option<WindowBackend>,
    /// Bumped whenever the provider slot is replaced so a stale worker result
    /// cannot touch a newer connection.
    window_provider_generation: u64,
    window_provider_unavailable: Option<WindowProviderUnavailable>,
    window_provider_discovery:
        Arc<dyn Fn() -> Result<Box<dyn WindowProvider>, WindowProviderUnavailable> + Send + Sync>,
    last_external_active: Option<WindowHandle>,
    /// Last window list the provider reported, kept in memory so opening the
    /// switcher is instant. Titles here are never logged, exported, or
    /// persisted, and the list is cleared when the switcher stops or the
    /// provider drops.
    last_known_windows: Vec<WindowInfo>,
    /// Latest request id handed to a background switcher refresh.
    window_switcher_request_counter: u64,
    /// The request whose refresh may update the open switcher; clearing it
    /// invalidates older in-flight refreshes.
    window_switcher_refresh_request: Option<u64>,
    window_switcher: SwitcherSession,
    window_switcher_settings: kestrel_core::WindowSwitcherSettings,
    system_monitor: SystemMonitorService<ProcSysMonitor>,
    /// The OS reports external-power changes; the listener starts with the feature.
    power_source_events: bool,
    process_inventory: ProcessInventoryService,
    listeners: ListenerService,
    process_limits: kestrel_core::ProcessConfiguration,
    /// `pidfd_open` works; checked once because the kernel cannot change.
    process_signalling: bool,
    /// Addresses fetched on request; dropped when hidden.
    local_addresses: Option<Result<Vec<kestrel_platform::network_addresses::LocalAddress>, String>>,
    /// This release's notes, shipped with the build.
    release_notes: Vec<Change>,
    /// Overview offers the notes until they are opened.
    whats_new_pending: bool,
    screen_tools: ScreenToolsService,
    /// Reads text from clipboard images with the screen-tools OCR settings.
    clipboard_ocr: Arc<dyn TextRecognizer>,
    camera: CameraPreviewService,
    recording: RecordingService,
    /// Detection shared with capability probes.
    recording_detection: Arc<Mutex<Option<RecordingDetection>>>,
    recording_settings: kestrel_core::RecordingConfiguration,
    /// Applications with playback, offered for one-application System audio.
    recording_applications: Vec<RecordingApplicationViewModel>,
    screen_tool_settings: kestrel_core::ScreenToolsConfiguration,
    alerts: AlertEngine,
    scratchpad: Option<ScratchpadService>,
    scratchpad_path: Option<PathBuf>,
    scratchpad_warning: Option<String>,
    scratchpad_policy: kestrel_core::ScratchpadConfiguration,
    shelf: ShelfService,
    shelf_path: Option<PathBuf>,
    /// Entries are written to the private file when this is on.
    shelf_keep: bool,
    shelf_policy: kestrel_core::ShelfConfiguration,
    quick_toggles: QuickToggleService,
    /// The length the next keep-awake session uses; memory only.
    keep_awake_choice: KeepAwakeDuration,
    /// Consent, the last result, and the dismissed version.
    update_service: kestrel_services::updates::UpdateService,
    update_state_path: Option<PathBuf>,
    /// Setup was finished or skipped, so the consent card may show.
    setup_done: bool,
    /// The applications-menu entry this AppImage can add for itself.
    desktop_entry: crate::desktop_entry::DesktopEntry,
    /// Whether the overlay's keyboard layout module is switched on.
    keyboard_layout_enabled: bool,
    /// Detects the layout source from the session, replaceable for tests.
    keyboard_layout_detection: Box<dyn Fn() -> KeyboardLayoutDetection + Send + Sync>,
    /// The detected keyboard layout source and its capability report.
    keyboard_layout_capability: Option<CapabilityReport>,
    keyboard_layout: Option<KeyboardLayoutService>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorTick {
    pub outcome: RefreshOutcome,
    pub alerts: Vec<AlertEvent>,
}

impl ApplicationRuntime {
    /// Builds the runtime; the update check reads and records its state in
    /// `update_state_path`, or keeps it in memory when that is absent.
    pub fn new(
        configuration: &ApplicationConfiguration,
        update_state_path: Option<PathBuf>,
    ) -> Result<Self, RegistryError> {
        Self::new_with_host(
            configuration,
            HostCapabilities {
                status_notifier: unavailable_capability(
                    "StatusNotifierItem registration was not attempted.",
                ),
                overlay: CapabilityReport::new(
                    OVERLAY_ID,
                    CapabilityStatus::Unsupported {
                        reason: "overlay placement was not checked".to_owned(),
                    },
                    "The status overlay needs a desktop session.",
                )
                .with_remediation("The window, tray, and shortcuts work without it."),
            },
            update_state_path,
        )
    }

    /// Builds the runtime with what the host observed about the tray and overlay.
    /// The update check reads and records its state in `update_state_path`.
    pub fn new_with_host(
        configuration: &ApplicationConfiguration,
        host: HostCapabilities,
        update_state_path: Option<PathBuf>,
    ) -> Result<Self, RegistryError> {
        Self::build(
            configuration,
            host,
            update_state_path,
            WindowAccess::platform(),
        )
    }

    fn build(
        configuration: &ApplicationConfiguration,
        host: HostCapabilities,
        update_state_path: Option<PathBuf>,
        window_access: WindowAccess,
    ) -> Result<Self, RegistryError> {
        let HostCapabilities {
            status_notifier: status_notifier_capability,
            overlay: overlay_capability,
        } = host;
        let WindowAccess {
            probe: window_switcher_probe,
            discover: window_provider_discovery,
        } = window_access;
        let mut registry = FeatureRegistry::default();
        // The sandbox only offers saved pins through the Secret portal; native
        // builds keep the Secret Service. The probe is one read-only property
        // read and only inside a sandbox.
        let clipboard_pin_portal = kestrel_platform::sandbox::flatpak()
            && kestrel_platform::secret_service::secret_portal_available();

        let command_surface = FeatureSpec::new(
            COMMAND_SURFACE_ID,
            "Command surface",
            CapabilityStatus::Supported,
        )
        .with_configurable(false)
        .with_cost(COMMAND_SURFACE_COST);
        registry.register_probe(
            command_surface.clone(),
            true,
            StaticCapabilityProbe::new(
                CapabilityReport::new(
                    command_surface.id,
                    CapabilityStatus::Supported,
                    "The normal window is always available as the command surface.",
                )
                .with_selected_backend("GTK/libadwaita normal window"),
            ),
        )?;
        // On unless turned off; it runs only where a tray host exists.
        let status_notifier_enabled = configuration
            .features
            .get(STATUS_NOTIFIER_ID)
            .is_none_or(|feature| feature.enabled);
        let status_notifier = FeatureSpec::new(
            STATUS_NOTIFIER_ID,
            "Tray icon",
            status_notifier_capability.status.clone(),
        )
        .with_cost(TRAY_COST);
        registry.register_probe(
            status_notifier,
            status_notifier_enabled,
            StaticCapabilityProbe::new(status_notifier_capability),
        )?;

        let system_monitor =
            FeatureSpec::new(SYSTEM_MONITOR_ID, "Monitoring", CapabilityStatus::Supported)
                .with_cost(cost(CostLevel::Low, CostLevel::Low, CostLevel::Moderate));
        let monitor_source = ProcSysMonitor::default();
        let audio_backend = PulseAudioBackend::new();
        registry.register_probe(
            system_monitor,
            configuration.feature_enabled(SYSTEM_MONITOR_ID),
            monitor_source.clone(),
        )?;
        let audio_mixer =
            FeatureSpec::new(AUDIO_MIXER_ID, "Audio mixer", CapabilityStatus::Supported)
                .with_cost(cost(CostLevel::None, CostLevel::Moderate, CostLevel::None));
        registry.register_probe(
            audio_mixer,
            configuration.feature_enabled(AUDIO_MIXER_ID),
            audio_backend,
        )?;

        let microphone = FeatureSpec::new(
            MICROPHONE_FEATURE_ID,
            "Microphone controls",
            CapabilityStatus::Supported,
        )
        .with_cost(cost(CostLevel::None, CostLevel::Low, CostLevel::Low));
        registry.register_probe(
            microphone,
            configuration.feature_enabled(MICROPHONE_FEATURE_ID),
            MicrophoneProbe::new(),
        )?;
        let speed_test = FeatureSpec::new(SPEED_TEST_ID, "Speed test", CapabilityStatus::Supported)
            .with_cost(cost(CostLevel::None, CostLevel::Moderate, CostLevel::None));
        registry.register_probe(
            speed_test,
            configuration.feature_enabled(SPEED_TEST_ID),
            SpeedTestProbe,
        )?;
        let capture_detection = Arc::new(Mutex::new(None));
        let capture = FeatureSpec::new(CAPTURE_ID, "Screenshots", CapabilityStatus::Supported)
            .with_cost(cost(CostLevel::None, CostLevel::Moderate, CostLevel::None));
        registry.register_probe(
            capture,
            configuration.feature_enabled(CAPTURE_ID),
            SharedCaptureProbe(Arc::clone(&capture_detection)),
        )?;
        let camera = FeatureSpec::new(CAMERA_ID, "Camera preview", CapabilityStatus::Supported)
            .with_cost(cost(CostLevel::None, CostLevel::Moderate, CostLevel::None));
        registry.register_probe(
            camera,
            configuration.feature_enabled(CAMERA_ID),
            CameraProbe,
        )?;
        let recording_detection = Arc::new(Mutex::new(None));
        let recording = FeatureSpec::new(
            RECORDING_ID,
            "Screen recording",
            CapabilityStatus::Supported,
        )
        .with_cost(cost(CostLevel::None, CostLevel::Moderate, CostLevel::None));
        registry.register_probe(
            recording,
            configuration.feature_enabled(RECORDING_ID),
            SharedRecordingProbe(Arc::clone(&recording_detection)),
        )?;
        for tool in ALL_SCREEN_TOOLS {
            let spec =
                FeatureSpec::new(tool.feature_id(), tool.label(), CapabilityStatus::Supported)
                    .with_cost(cost(CostLevel::None, CostLevel::Moderate, CostLevel::None));
            registry.register_probe(
                spec,
                configuration.feature_enabled(tool.feature_id()),
                ScreenToolProbe {
                    tool,
                    detection: Arc::clone(&capture_detection),
                },
            )?;
        }
        let processes = FeatureSpec::new(PROCESSES_ID, "Processes", CapabilityStatus::Supported)
            .with_cost(cost(CostLevel::None, CostLevel::Low, CostLevel::Moderate));
        registry.register_probe(
            processes,
            configuration.feature_enabled(PROCESSES_ID),
            ProcessProbe::default(),
        )?;
        let listeners = FeatureSpec::new(
            LISTENERS_FEATURE_ID,
            "Open ports",
            CapabilityStatus::Supported,
        )
        .with_cost(cost(CostLevel::None, CostLevel::Low, CostLevel::Low));
        registry.register_probe(
            listeners,
            configuration.feature_enabled(LISTENERS_FEATURE_ID),
            ListenersProbe::default(),
        )?;
        let clipboard_history = FeatureSpec::new(
            CLIPBOARD_HISTORY_ID,
            "Clipboard history",
            CapabilityStatus::Supported,
        )
        .with_cost(cost(
            CostLevel::Moderate,
            CostLevel::Moderate,
            CostLevel::Moderate,
        ));
        registry.register_probe(
            clipboard_history,
            configuration.feature_enabled(CLIPBOARD_HISTORY_ID),
            ClipboardCapabilityProbe::new(),
        )?;
        let command_bar =
            FeatureSpec::new(COMMAND_BAR_ID, "Command bar", CapabilityStatus::Supported)
                .with_cost(cost(CostLevel::None, CostLevel::Moderate, CostLevel::None));
        registry.register_probe(
            command_bar,
            configuration.feature_enabled(COMMAND_BAR_ID),
            CommandBarProbe::new(configuration.command_bar.clone()),
        )?;
        let window_switcher = FeatureSpec::new(
            WINDOW_SWITCHER_ID,
            "Window switcher",
            CapabilityStatus::Supported,
        )
        .with_cost(cost(CostLevel::None, CostLevel::Low, CostLevel::None));
        registry.register_probe(
            window_switcher,
            configuration.feature_enabled(WINDOW_SWITCHER_ID),
            WindowSwitcherProbe::new(window_switcher_probe),
        )?;
        let snippets = FeatureSpec::new(SNIPPETS_ID, "Snippets", CapabilityStatus::Supported)
            .with_cost(cost(CostLevel::None, CostLevel::Moderate, CostLevel::None));
        registry.register_probe(
            snippets,
            configuration.feature_enabled(SNIPPETS_ID),
            SnippetInsertionProbe::new(configuration.snippets.preferred_provider),
        )?;
        let scratchpad = FeatureSpec::new(SCRATCHPAD_ID, "Scratchpad", CapabilityStatus::Supported)
            .with_cost(cost(CostLevel::None, CostLevel::Low, CostLevel::None));
        registry.register_probe(
            scratchpad,
            configuration.feature_enabled(SCRATCHPAD_ID),
            StaticCapabilityProbe::new(CapabilityReport::new(
                SCRATCHPAD_ID,
                CapabilityStatus::Supported,
                "Private local scratchpad storage is available.",
            )),
        )?;
        let shelf = FeatureSpec::new(SHELF_ID, "Shelf", CapabilityStatus::Supported)
            .with_cost(cost(CostLevel::None, CostLevel::Low, CostLevel::None));
        registry.register_probe(
            shelf,
            configuration.feature_enabled(SHELF_ID),
            ShelfProbe(kestrel_platform::sandbox::flatpak()),
        )?;
        let overlay = FeatureSpec::new(
            OVERLAY_ID,
            "Status bar overlay",
            overlay_capability.status.clone(),
        )
        .with_cost(cost(CostLevel::Low, CostLevel::Low, CostLevel::None));
        registry.register_probe(
            overlay,
            configuration.feature_enabled(OVERLAY_ID),
            StaticCapabilityProbe::new(overlay_capability),
        )?;
        let global_shortcuts = FeatureSpec::new(
            GLOBAL_SHORTCUTS_ID,
            "Keyboard shortcuts",
            CapabilityStatus::Supported,
        )
        .with_cost(cost(CostLevel::None, CostLevel::Low, CostLevel::None));
        registry.register_probe(
            global_shortcuts,
            configuration.feature_enabled(GLOBAL_SHORTCUTS_ID),
            GlobalShortcutsProbe,
        )?;
        let quick_toggle_backend = LinuxQuickToggleBackend::new();
        for id in ALL_QUICK_TOGGLES {
            let enabled = configuration
                .features
                .get(id.feature_id())
                .map(|feature| feature.enabled)
                .unwrap_or(true);
            registry.register_probe(
                FeatureSpec::new(id.feature_id(), id.label(), CapabilityStatus::Supported)
                    .with_cost(quick_toggle_cost(id)),
                enabled,
                QuickToggleCapabilityProbe::new(quick_toggle_backend.clone(), id),
            )?;
        }
        let snippet_policy = SnippetPolicy::from_configuration(&configuration.snippets);
        let snippet_path = snippet_path();
        let loaded_snippets = snippet_path
            .as_deref()
            .map(|path| crate::snippets::load_snippets(path, snippet_policy))
            .unwrap_or_default();
        let mut snippet_warnings = loaded_snippets.warnings;
        if snippet_path.is_none() {
            snippet_warnings.push(ConfigurationWarning {
                feature_id: "snippets".to_owned(),
                reason: "No writable data directory was resolved, so snippets cannot be stored. \
                         Set XDG_DATA_HOME or HOME."
                    .to_owned(),
            });
        }
        let snippet_service = Self::build_snippet_service(configuration);
        let command_applications = Self::scan_command_applications(configuration);
        let command_application_items = Self::application_items(&command_applications);
        let command_feature_items = Self::feature_items(&registry);
        let command_index = CommandIndex::new(
            Self::snippet_items(&loaded_snippets.library),
            &configuration.command_bar.scripts,
        );
        let command_ranking_path = crate::command_bar::ranking_path();
        let loaded_ranking = command_ranking_path
            .as_deref()
            .map(crate::command_bar::load_ranking)
            .unwrap_or_default();
        let command_providers = Self::providers_from_configuration(configuration);
        let command_file_roots = configuration
            .command_bar
            .file_roots
            .iter()
            .map(std::path::PathBuf::from)
            .collect::<Vec<_>>();
        let command_max_results = configuration.command_bar.max_results as usize;
        let scratchpad_path = crate::snippets::kestrel_data_directory()
            .map(|directory| directory.join("scratchpad.json"));
        let scratchpad_service = scratchpad_path
            .clone()
            .filter(|_| configuration.feature_enabled(SCRATCHPAD_ID))
            .and_then(|path| ScratchpadService::open(path, configuration.scratchpad).ok());
        let shelf_path = crate::shelf_store::shelf_store_path();
        let shelf_keep = configuration.shelf.keep_across_restarts;
        let shelf_limits = configuration.shelf.limits();
        let (shelf_items, shelf_warning) = match shelf_path.as_deref() {
            Some(path) if shelf_keep => crate::shelf_store::load(path, &shelf_limits),
            _ => (Vec::new(), None),
        };
        if let Some(warning) = &shelf_warning {
            log::warn!(target: "files.shelf", "{warning}");
        }
        let mut shelf =
            ShelfService::new(shelf_limits).expect("the validated shelf limits are valid");
        shelf.restore(shelf_items);
        shelf.set_warning(shelf_warning);
        let command_launcher = ExternalLauncher::discover().ok();
        let command_ranking_warnings = loaded_ranking.warnings;
        let capture_directory = capture_directory();
        let (shortcut_requests, shortcut_skipped) =
            Self::shortcut_requests(&configuration.shortcuts);
        let stored_updates = crate::update_state::read(update_state_path.as_deref());
        let setup_done = crate::setup::state(crate::setup::state_path().as_deref())
            == crate::setup::SetupState::Done;
        let mut update_service = kestrel_services::updates::UpdateService::new(
            configuration.updates.check,
            stored_updates,
            &updates::current_version(),
        );
        // Self-update is offered only to a running AppImage; a packaged,
        // sandboxed, or development build cannot replace itself.
        update_service.set_self_update_available(
            !kestrel_platform::sandbox::flatpak()
                && kestrel_platform::update_install::running_appimage().is_some(),
        );

        let mut runtime = Self {
            registry,
            audio_mixer: AudioMixerService::with_policy(
                audio_backend,
                AudioPolicy::from_configuration(&configuration.audio),
            )
            .expect("the validated audio policy is valid"),
            microphone: MicrophoneService::new(PulseAudioBackend::new()),
            speed_test: SpeedTestService::new(
                CurlSpeedTestBackend::discover(),
                SpeedTestPolicy::from_configuration(&configuration.speed_test),
            ),
            capture: CaptureService::new(
                CapturePolicy::from_configuration(&configuration.capture),
                capture_directory.clone().unwrap_or_default(),
            ),
            capture_detection,
            recording_detection,
            recording_settings: configuration.recording.clone(),
            recording_applications: Vec::new(),
            recording: RecordingService::new(
                Arc::new(PortalRecordingBackend::new()),
                Arc::new(HelperTakeEditor::new()),
                crate::config::recordings_path()
                    .unwrap_or_else(|| std::env::temp_dir().join("Kestrel recordings")),
            ),
            capture_limits: configuration.capture,
            capture_storage: capture_directory.is_some(),
            global_shortcuts: GlobalShortcutService::new(),
            shortcut_requests,
            shortcut_bindings: configuration.shortcuts.bindings.clone(),
            shortcut_command_program: shortcuts::shortcut_command_program(),
            shortcut_skipped,
            shortcut_attempted: false,
            command_sender: None,
            clipboard_history: ClipboardHistoryService::new(Self::clipboard_policy(
                configuration,
                clipboard_pin_portal,
            ))
            .expect("the validated clipboard policy is valid"),
            clipboard_paste_unavailable: None,
            clipboard_pin_portal,
            clipboard_pin_store_ready: false,
            snippet_library: loaded_snippets.library,
            snippet_service,
            snippet_policy,
            snippet_insertion: None,
            snippet_provider_preference: configuration.snippets.preferred_provider,
            snippet_path,
            snippet_warnings,
            session_clipboard: Self::build_snippet_clipboard(),
            command_index,
            command_ranking: loaded_ranking.ranking,
            command_ranking_path,
            command_ranking_warnings,
            command_applications,
            command_application_items,
            command_providers,
            command_feature_items,
            command_file_roots,
            command_scripts: configuration.command_bar.scripts.clone(),
            command_max_results,
            command_launcher,
            window_provider: Arc::new(Mutex::new(None)),
            window_provider_backend: None,
            window_provider_generation: 0,
            window_provider_unavailable: None,
            window_provider_discovery,
            last_external_active: None,
            last_known_windows: Vec::new(),
            window_switcher_request_counter: 0,
            window_switcher_refresh_request: None,
            window_switcher: SwitcherSession::new(),
            window_switcher_settings: configuration.window_switcher,
            system_monitor: SystemMonitorService::new(
                monitor_source,
                Duration::from_millis(configuration.monitoring.refresh_interval_millis),
                configuration.monitoring.history_samples,
            )
            .expect("the validated monitor configuration is valid"),
            power_source_events: false,
            process_inventory: ProcessInventoryService::new(ProcessPolicy::from_configuration(
                configuration.processes,
            )),
            listeners: ListenerService::new(),
            process_limits: configuration.processes,
            process_signalling: PidfdSignaller::available(),
            local_addresses: None,
            release_notes: whats_new::shipped_changes(),
            whats_new_pending: false,
            screen_tools: ScreenToolsService::new(ocr_recognizer(&configuration.screen_tools)),
            clipboard_ocr: ocr_recognizer(&configuration.screen_tools),
            camera: CameraPreviewService::new(Arc::new(V4l2Camera)),
            screen_tool_settings: configuration.screen_tools.clone(),
            alerts: AlertEngine::new(AlertPolicy::from_configuration(
                &configuration.monitoring.alerts,
                Duration::from_millis(configuration.monitoring.refresh_interval_millis),
            )),
            scratchpad_warning: None,
            scratchpad: scratchpad_service,
            scratchpad_path: scratchpad_path.clone(),
            scratchpad_policy: configuration.scratchpad,
            shelf,
            shelf_path,
            shelf_keep,
            shelf_policy: configuration.shelf,
            quick_toggles: QuickToggleService::new(quick_toggle_backend),
            keep_awake_choice: KeepAwakeDuration::UntilStopped,
            update_service,
            update_state_path,
            setup_done,
            desktop_entry: crate::desktop_entry::DesktopEntry::from_environment(),
            keyboard_layout_enabled: configuration.overlay.keyboard_layout,
            keyboard_layout_detection: Box::new(KeyboardLayoutDetection::detect),
            keyboard_layout_capability: None,
            keyboard_layout: None,
        };
        runtime.configure_audio_preferences(&configuration.audio);
        runtime.refresh_desktop_entry();
        Ok(runtime)
    }

    /// Builds the runtime with a fixed window list instead of the desktop's
    /// window provider, so a test can exercise window features without a
    /// desktop session.
    #[doc(hidden)]
    pub fn new_with_test_windows_for_tests(
        configuration: &ApplicationConfiguration,
        windows: Vec<WindowInfo>,
        update_state_path: Option<PathBuf>,
    ) -> Result<Self, RegistryError> {
        let host = HostCapabilities {
            status_notifier: unavailable_capability(
                "StatusNotifierItem registration was not attempted.",
            ),
            overlay: CapabilityReport::new(
                OVERLAY_ID,
                CapabilityStatus::Unsupported {
                    reason: "overlay placement was not checked".to_owned(),
                },
                "No overlay surface was checked.",
            ),
        };
        let probe = Arc::new(|| {
            CapabilityReport::new(
                WINDOW_SWITCHER_ID,
                CapabilityStatus::Supported,
                "The window backend can list and activate windows.",
            )
            .with_evidence(CapabilityEvidence::new(
                "window_backend",
                WindowBackend::WlrForeignToplevel.evidence_value(),
            ))
        });
        let discover = Arc::new(move || {
            Ok(Box::new(TestWindowProvider {
                windows: windows.clone(),
            }) as Box<dyn WindowProvider>)
        });
        Self::build(
            configuration,
            host,
            update_state_path,
            WindowAccess { probe, discover },
        )
    }

    #[cfg(test)]
    pub(super) fn new_with_window_access_for_tests(
        configuration: &ApplicationConfiguration,
        window_access: WindowAccess,
    ) -> Result<Self, RegistryError> {
        Self::build(
            configuration,
            HostCapabilities {
                status_notifier: unavailable_capability(
                    "StatusNotifierItem registration was not attempted.",
                ),
                overlay: CapabilityReport::new(
                    OVERLAY_ID,
                    CapabilityStatus::Unsupported {
                        reason: "overlay placement was not checked".to_owned(),
                    },
                    "The status overlay needs a desktop session.",
                )
                .with_remediation("The window, tray, and shortcuts work without it."),
            },
            None,
            window_access,
        )
    }

    pub fn start(&mut self) {
        self.registry.start_enabled();
        self.log_lifecycle(&[]);
        self.reconcile_resources();
        if self.system_monitor_is_running() {
            self.system_monitor.refresh(Duration::ZERO);
        }
        if self.audio_mixer_is_running() {
            let _ = self.audio_mixer.refresh();
        }
        if self.microphone_is_running() {
            let _ = self.microphone.refresh();
        }
        self.refresh_quick_toggles();
    }

    /// Stops every feature and releases the session resources an uninstall
    /// deletes, using the same lifecycle path as normal shutdown.
    pub fn shutdown(&mut self) {
        let feature_ids = self
            .registry
            .registrations()
            .map(|registration| registration.feature.id)
            .collect::<Vec<_>>();
        for feature_id in feature_ids {
            let _ = self.registry.set_enabled(feature_id, false);
        }
        self.registry.start_enabled();
        self.reconcile_resources();
    }

    pub fn refresh_capabilities(&mut self) -> Result<(), RegistryError> {
        let before = self.feature_states();
        let feature_ids = self
            .registry
            .registrations()
            .map(|registration| registration.feature.id)
            .collect::<Vec<_>>();
        for feature_id in feature_ids {
            self.registry.refresh_capability(feature_id)?;
        }
        self.registry.start_enabled();
        if self.shelf_expire() > 0 {
            let _ = self.shelf_save();
        }
        self.log_lifecycle(&before);
        // A refresh retries a window list that was unavailable.
        self.window_provider_unavailable = None;
        self.reset_keyboard_layout_capability();
        self.reconcile_resources();
        // Re-probe and resample after device loss.
        if self.audio_mixer_is_running() {
            let _ = self.audio_mixer.refresh();
        }
        if self.microphone_is_running() {
            let _ = self.microphone.refresh();
        }
        self.refresh_recording_applications();
        // Takes and captures another program added or removed appear without a restart.
        self.recording.refresh();
        self.capture.refresh();
        self.refresh_quick_toggles();
        Ok(())
    }

    pub fn apply_configuration(
        &mut self,
        configuration: &ApplicationConfiguration,
    ) -> Result<(), RegistryError> {
        let before = self.feature_states();
        self.update_service.set_check(configuration.updates.check);
        self.screen_tool_settings = configuration.screen_tools.clone();
        self.recording_settings = configuration.recording.clone();
        self.screen_tools
            .set_recognizer(ocr_recognizer(&configuration.screen_tools));
        self.clipboard_ocr = ocr_recognizer(&configuration.screen_tools);
        self.keyboard_layout_enabled = configuration.overlay.keyboard_layout;
        self.system_monitor
            .reconfigure(
                Duration::from_millis(configuration.monitoring.refresh_interval_millis),
                configuration.monitoring.history_samples,
            )
            .expect("the validated monitor configuration is valid");
        self.alerts.set_policy(AlertPolicy::from_configuration(
            &configuration.monitoring.alerts,
            Duration::from_millis(configuration.monitoring.refresh_interval_millis),
        ));
        self.audio_mixer
            .set_policy(AudioPolicy::from_configuration(&configuration.audio))
            .expect("the validated audio policy is valid");
        self.configure_audio_preferences(&configuration.audio);
        if self.audio_mixer_is_running() {
            let _ = self.audio_mixer.refresh();
        }
        if self.microphone_is_running() {
            let _ = self.microphone.refresh();
        }
        self.speed_test
            .set_policy(SpeedTestPolicy::from_configuration(
                &configuration.speed_test,
            ));
        self.capture
            .set_policy(CapturePolicy::from_configuration(&configuration.capture));
        self.capture_limits = configuration.capture;
        self.process_limits = configuration.processes;
        self.process_inventory
            .set_policy(ProcessPolicy::from_configuration(configuration.processes));
        let (requests, skipped) = Self::shortcut_requests(&configuration.shortcuts);
        if requests != self.shortcut_requests {
            self.global_shortcuts.stop();
            self.shortcut_attempted = false;
        }
        self.shortcut_requests = requests;
        self.shortcut_skipped = skipped;
        self.shortcut_bindings = configuration.shortcuts.bindings.clone();
        if self.microphone_is_running() {
            let _ = self.microphone.refresh();
        }
        if self.clipboard_history_is_running() {
            self.ensure_clipboard_pin_key_store(configuration.clipboard.keep_pinned);
            let _ = self.clipboard_history.set_policy(Self::clipboard_policy(
                configuration,
                self.clipboard_pin_portal,
            ));
        }
        self.snippet_policy = SnippetPolicy::from_configuration(&configuration.snippets);
        self.snippet_provider_preference = configuration.snippets.preferred_provider;
        self.snippet_service = Self::build_snippet_service(configuration);
        if self.clipboard_history_is_running() {
            self.configure_clipboard_paste();
        }
        self.command_scripts = configuration.command_bar.scripts.clone();
        self.command_providers = Self::providers_from_configuration(configuration);
        self.command_file_roots = configuration
            .command_bar
            .file_roots
            .iter()
            .map(std::path::PathBuf::from)
            .collect();
        self.command_max_results = configuration.command_bar.max_results as usize;
        self.command_applications = Self::scan_command_applications(configuration);
        self.rebuild_command_index();
        self.scratchpad_policy = configuration.scratchpad;
        if let Some(scratchpad) = self.scratchpad.as_mut() {
            scratchpad.set_policy(configuration.scratchpad);
        }
        self.shelf_policy = configuration.shelf;
        self.shelf.set_limits(configuration.shelf.limits());
        self.shelf_keep = configuration.shelf.keep_across_restarts;
        self.window_switcher_settings = configuration.window_switcher;
        let desired = self
            .registry
            .registrations()
            .filter(|registration| registration.feature.configurable)
            .map(|registration| {
                (
                    registration.feature.id,
                    configuration
                        .features
                        .get(registration.feature.id)
                        .map(|feature| feature.enabled)
                        .unwrap_or_else(|| Self::default_enabled(registration.feature.id)),
                )
            })
            .collect::<Vec<_>>();
        for (feature_id, enabled) in desired {
            self.registry.set_enabled(feature_id, enabled)?;
        }
        self.registry.start_enabled();
        self.log_lifecycle(&before);
        self.reconcile_resources();
        self.refresh_quick_toggles();
        Ok(())
    }

    /// Applies a built-in policy and returns the exact prior feature map.
    pub fn apply_preset(
        &mut self,
        configuration: &mut ApplicationConfiguration,
        preset: FeaturePreset,
    ) -> Result<FeatureConfigurationSnapshot, RegistryError> {
        self.apply_setup(configuration, Some(preset), &[])
    }

    /// Applies a setup choice as one reversible change: the preset's features
    /// minus those left off. No preset changes nothing.
    pub fn apply_setup(
        &mut self,
        configuration: &mut ApplicationConfiguration,
        preset: Option<FeaturePreset>,
        left_off: &[String],
    ) -> Result<FeatureConfigurationSnapshot, RegistryError> {
        let snapshot = configuration.snapshot_features();
        let Some(preset) = preset else {
            return Ok(snapshot);
        };
        for (feature_id, enabled) in
            crate::setup::setup_features(Some(preset), left_off, &self.preset_features())
        {
            configuration
                .features
                .entry(feature_id)
                .or_default()
                .enabled = enabled;
        }
        if let Err(error) = self.apply_configuration(configuration) {
            configuration.restore_features(&snapshot);
            let _ = self.apply_configuration(configuration);
            return Err(error);
        }
        Ok(snapshot)
    }

    /// The features presets choose between; the tray stays as the user left it.
    fn preset_features(&self) -> Vec<&'static str> {
        self.registry
            .registrations()
            .filter(|registration| {
                registration.feature.configurable && registration.feature.id != STATUS_NOTIFIER_ID
            })
            .map(|registration| registration.feature.id)
            .collect()
    }

    /// Restores a consumed preset snapshot and reapplies its enablement.
    pub fn undo_preset(
        &mut self,
        configuration: &mut ApplicationConfiguration,
        snapshot: FeatureConfigurationSnapshot,
    ) -> Result<(), RegistryError> {
        configuration.restore_feature_snapshot(snapshot);
        self.apply_configuration(configuration)
    }
    pub fn registrations(&self) -> impl Iterator<Item = &ServiceRegistration> {
        self.registry.registrations()
    }

    /// One tab-separated line per feature: lifecycle, enablement, capability
    /// kind, and the typed counters the recovery checks assert on. Clipboard
    /// content, device names, and paths never appear.
    pub fn diagnostics_state(&self) -> String {
        let clipboard = self.clipboard_snapshot();
        let audio = self.audio_snapshot();
        let microphone = self.microphone_snapshot();
        let recording = self.recording.snapshot();
        let mut output = String::new();
        for registration in self.registry.registrations() {
            let feature = &registration.feature;
            let mut line = format!(
                "feature\t{}\tlifecycle={}\tenabled={}\tcapability={}",
                feature.id,
                lifecycle_label(registration.lifecycle()),
                u8::from(registration.enabled),
                capability_label(&registration.capability.status),
            );
            if feature.id == CLIPBOARD_HISTORY_ID {
                line.push_str(&format!(
                    "\titems={}\twipes={}\twatch={}\tpin={}",
                    clipboard.items.len(),
                    clipboard.wipe_count,
                    clipboard.watch_mode.evidence_value(),
                    pin_store_label(clipboard.pin_store.state)
                ));
            }
            if feature.id == COMMAND_BAR_ID {
                let windows = match self.window_provider_backend {
                    Some(backend) => backend.evidence_value(),
                    None if self.window_provider_unavailable.is_some() => "unavailable",
                    None => "inactive",
                };
                line.push_str(&format!("\twindows={windows}"));
            }
            if feature.id == WINDOW_SWITCHER_ID {
                let provider = match self.window_provider_backend {
                    Some(backend) => backend.evidence_value(),
                    None if self.window_provider_unavailable.is_some() => "unavailable",
                    None => "inactive",
                };
                line.push_str(&format!(
                    "\tprovider={provider}\tknown_windows={}",
                    self.last_known_windows.len()
                ));
            }
            if feature.id == AUDIO_MIXER_ID {
                line.push_str(&format!("\toutputs={}", audio.outputs.len()));
            }
            if feature.id == MICROPHONE_FEATURE_ID {
                line.push_str(&format!("\tinputs={}", microphone.inputs.len()));
            }
            if feature.id == RECORDING_ID {
                line.push_str(&format!(
                    "\tphase={}",
                    recording_phase_label(&recording.phase)
                ));
            }
            if feature.id == QuickToggleId::KeepAwake.feature_id() {
                line.push_str(&format!(
                    "\tactive={}",
                    u8::from(self.keep_awake_is_active())
                ));
            }
            if let Some(snapshot) = self
                .quick_toggles
                .snapshots()
                .find(|snapshot| snapshot.id.feature_id() == feature.id)
            {
                if let Some(error) = &snapshot.error {
                    line.push_str(&format!("\terror={}", quick_toggle_error_label(error.kind)));
                }
            }
            output.push_str(&line);
            output.push('\n');
        }
        output
    }

    pub fn view_model_with_panels(
        &self,
        warnings: &[ConfigurationWarning],
        configuration: &ApplicationConfiguration,
        can_undo: bool,
        clipboard: ClipboardQuery<'_>,
        snippets: SnippetQuery<'_>,
        command_bar: CommandBarQuery<'_>,
    ) -> ApplicationViewModel {
        let mut model = ApplicationViewModel::new(
            self.registrations(),
            self.quick_toggles.snapshots(),
            AudioPresentation {
                snapshot: Some(self.audio_mixer.latest()),
                running: self.audio_mixer_is_running(),
                policy: self.audio_mixer.policy(),
            },
            MicrophonePresentation {
                snapshot: self.microphone.latest(),
                running: self.microphone_is_running(),
            },
            SpeedTestPresentation {
                snapshot: self.speed_test.snapshot(),
                running: self.speed_test_is_running(),
            },
            ShortcutsPresentation {
                status: self.global_shortcuts.snapshot(),
                available: self.global_shortcuts_available(),
                running: self.global_shortcuts_is_running(),
                configured: &self.shortcut_bindings,
                skipped: &self.shortcut_skipped,
                command_program: &self.shortcut_command_program,
            },
            self.capture_presentation(),
            ClipboardPresentation {
                snapshot: Some(self.clipboard_history.latest()),
                running: self.clipboard_history_is_running(),
                search_query: clipboard.query,
                matches: clipboard.matches,
                preview: clipboard.preview,
                ocr_unavailable: clipboard_ocr_unavailable(),
                paste_unavailable: self.clipboard_paste_unavailable(),
                pin_key_from_portal: self.clipboard_pin_portal,
                pin_file_present: crate::config::clipboard_pins_path()
                    .is_some_and(|path| path.exists()),
            },
            SnippetsPresentation {
                library: &self.snippet_library,
                policy: self.snippet_policy,
                running: self.snippets_running(),
                provider: self.snippet_provider(),
                unavailable_reason: self.snippet_unavailable_reason(),
                stopped_reason: self.snippets_stopped_reason(),
                directory: self.snippet_directory(),
                provider_preference: self.snippet_provider_preference,
                search_query: snippets.query,
                matches: snippets.matches,
                draft: snippets.draft,
                draft_error: snippets.error,
                warnings: &self.snippet_warnings,
            },
            CommandBarPresentation {
                running: self.command_bar_running(),
                max_results: self.command_max_results as u32,
                providers: self.command_providers,
                launcher: self.command_launcher_name(),
                applications: self.command_applications.len(),
                file_roots: self.command_file_roots.len(),
                scripts: self.command_scripts.len(),
                windows_status: self
                    .window_provider_backend
                    .map(|backend| backend.label().to_owned())
                    .or_else(|| {
                        self.window_provider_unavailable
                            .as_ref()
                            .map(ToString::to_string)
                    })
                    .unwrap_or_else(|| "Window provider unavailable".to_owned()),
                clipboard_status: if self.clipboard_history_is_running() {
                    "clipboard history running".to_owned()
                } else {
                    "clipboard history stopped".to_owned()
                },
                query: command_bar.query,
                results: command_bar.results,
                ranking: &self.command_ranking,
                warnings: &self.command_ranking_warnings,
            },
            MonitorPresentation {
                snapshot: self.system_monitor.latest(),
                history: self.system_monitor.history_summary(),
                alerts: self.alerts.snapshot(),
                running: self.system_monitor_is_running(),
            },
            warnings,
            configuration,
            can_undo,
        );
        model.overlay.keyboard_layout = self.keyboard_layout_view_model();
        model.monitor = model
            .monitor
            .with_local_addresses(self.local_addresses.as_ref());
        model.autostart_unavailable = crate::autostart::unavailable_reason();
        model.scratchpad = self.scratchpad_view_model();
        model.shelf = self.shelf_view_model();
        model.processes = self.processes_view_model("");
        model.screen_tools = self.screen_tools_view_model();
        model.camera = self.camera_view_model();
        model.recording = self.recording_view_model();
        model.listeners = self.listeners_view_model();
        model.apply_tool_actions();
        if let Some(snapshot) = self
            .quick_toggles
            .snapshots()
            .find(|snapshot| snapshot.id == QuickToggleId::KeepAwake)
        {
            let now = kestrel_platform::clock::boot_time();
            let stamp = KeepAwakeStamp {
                revision: self.quick_toggles.keep_awake_revision(),
                observed_at: now,
            };
            if let Some(keep_awake) = model
                .quick_toggles
                .iter_mut()
                .find(|toggle| toggle.id == QuickToggleId::KeepAwake)
            {
                keep_awake.attach_keep_awake(snapshot, self.keep_awake_choice, now, stamp);
            }
        }
        model.whats_new = WhatsNewViewModel::new(
            &self.release_notes,
            self.whats_new_pending,
            &model.features,
            configuration,
        );
        model.updates = UpdatesViewModel::new(
            self.update_service.check(),
            &self.update_service.snapshot(),
            self.setup_done,
            self.previous_update_available(),
            SystemTime::now(),
        );
        model.desktop_entry = self.desktop_entry_view_model();
        model.window_switcher = self.window_switcher_view_model();
        model
    }

    /// At startup: whether Overview offers this release's notes.
    pub fn start_whats_new(&mut self, configuration: &ApplicationConfiguration) {
        let path = whats_new::state_path();
        let last = path.as_deref().and_then(whats_new::read_last_version);
        let (pending, record) = whats_new::offer_after_update(
            last.as_deref(),
            whats_new::CURRENT_VERSION,
            &self.release_notes,
            configuration.startup.whats_new,
            |feature| whats_new::in_use(configuration, feature),
        );
        self.whats_new_pending = pending;
        if record {
            whats_new::record_current_version(path.as_deref());
        }
    }

    /// The notes were opened; Overview stops offering them.
    pub fn mark_whats_new_read(&mut self) {
        self.whats_new_pending = false;
        whats_new::record_current_version(whats_new::state_path().as_deref());
    }

    fn reconcile_resources(&mut self) {
        self.reconcile_window_provider();
        self.reconcile_power_source_watch();
        self.reconcile_keyboard_layout();
        // Stop services to release claims and join workers.
        if !self.camera_is_running() {
            self.camera.stop();
        }
        if !self.recording_is_running() {
            // Completes a running take before the feature stops.
            self.recording.shutdown();
        }
        if ALL_SCREEN_TOOLS
            .into_iter()
            .any(|tool| self.screen_tool_is_running(tool))
        {
            if !self.screen_tools.is_running() {
                // A failed start leaves every job refusing with a message.
                let _ = self.screen_tools.start();
            }
        } else {
            self.screen_tools.stop();
        }
        if self.processes_is_running() {
            if !self.process_inventory.is_running() {
                self.process_inventory.start(ProcfsProcesses::new("/proc"));
            }
        } else {
            self.process_inventory.stop();
        }
        if !self.listeners_is_running() {
            self.listeners.clear();
        }
        if !self.microphone_is_running() {
            self.microphone.reset();
        }
        if !self.speed_test_is_running() {
            self.speed_test.stop();
        }
        if self.capture_is_running() {
            if !self.capture.is_started() && self.capture_storage {
                // A storage failure is reported through the snapshot.
                let _ = self.capture.start();
            }
        } else {
            self.capture.stop();
        }
        if self.global_shortcuts_is_running() {
            if !self.shortcut_attempted {
                self.start_global_shortcuts();
            }
        } else {
            self.global_shortcuts.stop();
            self.shortcut_attempted = false;
        }
        if self.clipboard_history_is_running() {
            if !self.clipboard_worker_is_running() {
                let _ = self.start_clipboard_history();
            }
        } else {
            self.clipboard_history.stop();
        }
        if !self.snippets_running() {
            self.cancel_snippet_insert();
        }

        if self.scratchpad_is_running() {
            if self.scratchpad.is_none() {
                self.scratchpad = self
                    .scratchpad_path
                    .clone()
                    .and_then(|path| ScratchpadService::open(path, self.scratchpad_policy).ok());
                if self.scratchpad.is_some() {
                    self.scratchpad_warning = None;
                }
            }
        } else if let Some(mut service) = self.scratchpad.take() {
            if let Err(error) = service.stop() {
                self.scratchpad_warning = Some(error.to_string());
            }
        }
        if !self.quick_toggle_is_running(QuickToggleId::KeepAwake) {
            self.quick_toggles.stop(QuickToggleId::KeepAwake);
        }
    }

    /// The window list lives while the command bar runs with window results on
    /// or the window switcher runs; discovery is read-only and retried only
    /// after a capability refresh. Closing the switcher drops its state.
    fn reconcile_window_provider(&mut self) {
        if !self.window_switcher_running() {
            self.window_switcher.cancel();
            self.window_switcher_refresh_request = None;
            self.last_known_windows.clear();
        }
        let needed = self.window_switcher_running()
            || (self.command_bar_running() && self.command_providers.windows);
        if !needed {
            self.window_provider_unavailable = None;
            self.drop_window_provider();
            return;
        }
        if self.window_provider_backend.is_some() || self.window_provider_unavailable.is_some() {
            return;
        }
        match (self.window_provider_discovery)() {
            Ok(provider) => self.install_window_provider(provider),
            Err(unavailable) => self.window_provider_unavailable = Some(unavailable),
        }
    }

    fn install_window_provider(&mut self, provider: Box<dyn WindowProvider>) {
        self.window_provider_backend = Some(provider.backend());
        self.window_provider = Arc::new(Mutex::new(Some(provider)));
        self.window_provider_generation = self.window_provider_generation.wrapping_add(1);
        self.window_provider_unavailable = None;
    }

    /// Replaces the provider slot without locking the old slot, so a stalled
    /// background refresh cannot delay teardown. The old worker's connection
    /// generation no longer matches and its result is discarded.
    fn drop_window_provider(&mut self) {
        self.window_provider = Arc::new(Mutex::new(None));
        self.window_provider_backend = None;
        self.window_provider_generation = self.window_provider_generation.wrapping_add(1);
        self.last_known_windows.clear();
        self.window_switcher_refresh_request = None;
        self.window_switcher.reset_provider_history();
    }

    fn disconnect_window_provider(&mut self, error: &WindowError) -> WindowProviderUnavailable {
        self.drop_window_provider();
        let unavailable = WindowProviderUnavailable {
            summary: format!("The window list stopped responding: {error}"),
            remediation: "Refresh capabilities to reconnect.".to_owned(),
        };
        self.window_provider_unavailable = Some(unavailable.clone());
        unavailable
    }

    fn default_enabled(feature_id: &str) -> bool {
        feature_id == STATUS_NOTIFIER_ID
            || ALL_QUICK_TOGGLES
                .into_iter()
                .any(|id| id.feature_id() == feature_id)
    }
}

fn lifecycle_label(lifecycle: ServiceLifecycle) -> &'static str {
    match lifecycle {
        ServiceLifecycle::Registered => "registered",
        ServiceLifecycle::Available => "available",
        ServiceLifecycle::Unavailable => "unavailable",
        ServiceLifecycle::Running => "running",
    }
}

fn capability_label(status: &CapabilityStatus) -> String {
    match status {
        CapabilityStatus::Supported => "supported".to_owned(),
        CapabilityStatus::Limited { .. } => "limited".to_owned(),
        CapabilityStatus::NeedsPermission { permission } => {
            format!("needs-permission:{}", permission_label(*permission))
        }
        CapabilityStatus::MissingDependency { name } => {
            format!("missing-dependency:{name}")
        }
        CapabilityStatus::Unsupported { .. } => "unsupported".to_owned(),
    }
}

fn permission_label(permission: kestrel_core::Permission) -> &'static str {
    use kestrel_core::Permission;
    match permission {
        Permission::ScreenCapture => "screen-capture",
        Permission::GlobalShortcut => "global-shortcut",
        Permission::InputInjection => "input-injection",
        Permission::HardwareControl => "hardware-control",
        Permission::SessionControl => "session-control",
        Permission::DesktopSettings => "desktop-settings",
        Permission::NetworkControl => "network-control",
        Permission::FileDeletion => "file-deletion",
        Permission::RemovableMedia => "removable-media",
        Permission::Camera => "camera",
        Permission::Notifications => "notifications",
    }
}

fn quick_toggle_error_label(kind: QuickToggleErrorKind) -> &'static str {
    match kind {
        QuickToggleErrorKind::Unavailable => "unavailable",
        QuickToggleErrorKind::PermissionDenied => "permission-denied",
        QuickToggleErrorKind::InvalidRequest => "invalid-request",
        QuickToggleErrorKind::ConfirmationRequired => "confirmation-required",
        QuickToggleErrorKind::Protocol => "protocol",
        QuickToggleErrorKind::Io => "io",
    }
}

fn recording_phase_label(phase: &RecordingPhase) -> &'static str {
    match phase {
        RecordingPhase::Idle => "idle",
        RecordingPhase::Requesting { .. } => "requesting",
        RecordingPhase::ChoosingArea { .. } => "choosing-area",
        RecordingPhase::Recording { paused: true, .. } => "paused",
        RecordingPhase::Recording { paused: false, .. } => "recording",
        RecordingPhase::Stopping => "stopping",
        RecordingPhase::Completed { .. } => "completed",
        RecordingPhase::Failed { .. } => "failed",
    }
}

fn pin_store_label(state: kestrel_services::clipboard::PinStoreState) -> &'static str {
    use kestrel_services::clipboard::PinStoreState;
    match state {
        PinStoreState::Disabled => "disabled",
        PinStoreState::Idle => "idle",
        PinStoreState::Saving => "saving",
        PinStoreState::Saved => "saved",
        PinStoreState::Unavailable => "unavailable",
        PinStoreState::Locked => "locked",
        PinStoreState::Cancelled => "cancelled",
        PinStoreState::Unreadable => "unreadable",
        PinStoreState::ReadFailed => "read-failed",
        PinStoreState::Held => "held",
        PinStoreState::Sandboxed => "sandboxed",
        PinStoreState::Failed => "failed",
    }
}

mod audio;
mod capture;
mod clipboard;
mod command_bar;
mod desktop_entry;
mod keyboard_layout;
mod lifecycle;
mod probes;
mod processes;
mod quick_toggles;
mod recording;
mod scratchpad;
mod shelf;
mod shortcuts;
mod snippets;
mod system;
#[cfg(test)]
mod test_support;
mod updates;
mod window_decision;
mod window_switcher;

use capture::capture_directory;
pub use clipboard::CleanLinkOutcome;
pub use probes::CommandBarProbe;
use probes::{
    ScreenToolProbe, SharedCaptureProbe, SharedRecordingProbe, ShelfProbe, WindowSwitcherProbe,
    clipboard_ocr_unavailable, ocr_recognizer,
};
pub use processes::run_process_action;
pub use snippets::SnippetSaveError;
pub use window_decision::ApplicationWindowDecision;
use window_decision::{decide_application_window_action, is_kestrel_window};
pub use window_switcher::{
    WindowSwitcherCommitOutcome, WindowSwitcherOpen, WindowSwitcherRefresh,
    WindowSwitcherRefreshApplied, WindowSwitcherRefreshOutcome,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::STATUS_NOTIFIER_ID;
    use kestrel_core::{ApplicationConfiguration, CapabilityReport, CapabilityStatus};
    use kestrel_platform::{
        audio::{FEATURE_ID as AUDIO_MIXER_ID, MICROPHONE_FEATURE_ID},
        clipboard::FEATURE_ID as CLIPBOARD_HISTORY_ID,
        quick_toggles::{ALL_QUICK_TOGGLES, KEEP_AWAKE_ID, SCREEN_LOCK_ID},
        system_monitor::FEATURE_ID as SYSTEM_MONITOR_ID,
    };
    #[test]
    fn diagnostics_cover_every_feature_without_user_content() {
        let runtime = ApplicationRuntime::new(&ApplicationConfiguration::default(), None)
            .expect("runtime builds");
        let state = runtime.diagnostics_state();
        let registrations = runtime.registrations().collect::<Vec<_>>();
        let lines = state.lines().collect::<Vec<_>>();

        assert_eq!(lines.len(), registrations.len());
        for (line, registration) in lines.iter().zip(&registrations) {
            let fields = line.split('\t').collect::<Vec<_>>();
            assert_eq!(fields[0], "feature", "{line}");
            assert_eq!(fields[1], registration.feature.id, "{line}");
            assert!(
                fields.iter().any(|field| field.starts_with("lifecycle=")),
                "{line}"
            );
            assert!(
                fields.iter().any(|field| field.starts_with("capability=")),
                "{line}"
            );
        }
        assert!(
            state
                .lines()
                .any(|line| line.contains("\tclipboard.history\t")
                    && line.contains("\titems=0\t")
                    && line.contains("\tpin=")),
            "clipboard state is a counter and a pin-store state, not content"
        );
        assert!(
            state.lines().any(
                |line| line.contains("\tcommands.bar\t") && line.contains("\twindows=inactive")
            ),
            "the command bar reports whether a window provider is live"
        );
        assert!(
            state
                .lines()
                .any(|line| line.contains("\tpower.keep-awake\t") && line.contains("\tactive=0")),
            "keep-awake reports whether an inhibitor is held"
        );
        assert!(!state.contains('/'), "no paths appear in diagnostics");
    }

    #[test]
    fn startup_keeps_unavailable_features_visible() {
        let mut runtime = ApplicationRuntime::new(&ApplicationConfiguration::default(), None)
            .expect("runtime builds");
        runtime.start();
        runtime
            .refresh_capabilities()
            .expect("static capability refreshes");

        let registrations = runtime.registrations().collect::<Vec<_>>();
        assert!(
            registrations
                .iter()
                .any(
                    |registration| registration.feature.id == "app.command-surface"
                        && registration.running
                )
        );
        let switches = ApplicationRuntime::feature_items(&runtime.registry);
        let has_switch = |feature_id: &str| {
            switches
                .iter()
                .any(|item| item.id == format!("feature:{feature_id}"))
        };
        assert!(
            !has_switch("app.command-surface"),
            "the window is no switch"
        );
        assert!(has_switch(STATUS_NOTIFIER_ID), "the tray can be turned off");
        for feature_id in [AUDIO_MIXER_ID, CLIPBOARD_HISTORY_ID, STATUS_NOTIFIER_ID] {
            let registration = registrations
                .iter()
                .find(|registration| registration.feature.id == feature_id)
                .expect("feature remains visible");
            assert!(!registration.running);
        }
        for id in ALL_QUICK_TOGGLES {
            assert!(
                registrations
                    .iter()
                    .any(|registration| registration.feature.id == id.feature_id()),
                "{} remains visible",
                id.feature_id()
            );
        }
        assert!(
            registrations
                .iter()
                .any(|registration| registration.feature.id == SYSTEM_MONITOR_ID)
        );
        for registration in registrations
            .iter()
            .filter(|registration| !registration.available)
        {
            assert!(
                registration.capability.remediation.is_some(),
                "{} must explain remediation when unavailable",
                registration.feature.id
            );
        }

        // Shipped notes name real features, and the ones in use lead.
        let shipped = whats_new::shipped_changes();
        for change in &shipped {
            assert!(
                change.feature == whats_new::APP_WIDE
                    || registrations
                        .iter()
                        .any(|registration| registration.feature.id == change.feature),
                "{} is a registered feature",
                change.feature
            );
        }
        let mut configuration = ApplicationConfiguration::default();
        configuration
            .set_feature_enabled("capture.screenshot", true)
            .expect("valid feature");
        let features = registrations
            .iter()
            .map(|registration| crate::view_model::FeatureViewModel::from(*registration))
            .collect::<Vec<_>>();
        let empty = WhatsNewViewModel::new(&[], true, &features, &configuration);
        assert!(empty.sections.is_empty());
        assert!(empty.banner.is_none());
        let notes = [
            Change {
                feature: whats_new::APP_WIDE.to_owned(),
                text: "App-wide.".to_owned(),
            },
            Change {
                feature: "capture.screenshot".to_owned(),
                text: "Screenshots.".to_owned(),
            },
        ];
        let offered = WhatsNewViewModel::new(&notes, true, &features, &configuration);
        let order = offered
            .sections
            .iter()
            .map(|section| (section.title.as_str(), section.in_use))
            .collect::<Vec<_>>();
        assert_eq!(order.first(), Some(&("Kestrel", true)));
        assert!(
            order.windows(2).all(|pair| pair[0].1 >= pair[1].1),
            "sections in use come first: {order:?}"
        );
        let screenshot = features
            .iter()
            .find(|feature| feature.id == "capture.screenshot")
            .expect("registered");
        assert!(order.contains(&(screenshot.label.as_str(), true)));
        assert!(offered.banner.is_some());
        assert!(
            WhatsNewViewModel::new(&notes, false, &features, &configuration)
                .banner
                .is_none()
        );
    }
    #[test]
    fn successful_status_notifier_registration_is_reported_as_running() {
        let report = CapabilityReport::new(
            STATUS_NOTIFIER_ID,
            CapabilityStatus::Supported,
            "The tray host accepted Kestrel.",
        )
        .with_selected_backend("StatusNotifierItem");
        let mut runtime = ApplicationRuntime::new_with_host(
            &ApplicationConfiguration::default(),
            HostCapabilities {
                status_notifier: report,
                overlay: CapabilityReport::new(
                    OVERLAY_ID,
                    CapabilityStatus::Supported,
                    "Layer-shell overlays are available.",
                ),
            },
            None,
        )
        .expect("runtime builds");

        runtime.start();

        let tray = runtime
            .registrations()
            .find(|registration| registration.feature.id == STATUS_NOTIFIER_ID)
            .expect("tray integration remains visible");
        assert!(tray.running);
        assert_eq!(
            tray.capability.selected_backend.as_deref(),
            Some("StatusNotifierItem")
        );
    }
    #[test]
    fn preset_policy_is_observable_and_undo_restores_the_exact_feature_map() {
        let mut configuration = ApplicationConfiguration::default();
        configuration
            .set_feature_enabled(SYSTEM_MONITOR_ID, false)
            .expect("feature ID is valid");
        configuration
            .set_feature_enabled(CLIPBOARD_HISTORY_ID, true)
            .expect("feature ID is valid");
        configuration
            .set_feature_enabled("feature.preserved", false)
            .expect("feature ID is valid");
        let original_features = configuration.features.clone();
        let mut runtime = ApplicationRuntime::new(&configuration, None).expect("runtime builds");

        let snapshot = runtime
            .apply_preset(&mut configuration, FeaturePreset::Essentials)
            .expect("preset applies");

        assert_eq!(snapshot.features, original_features);
        for registration in runtime.registrations().filter(|registration| {
            registration.feature.configurable && registration.feature.id != STATUS_NOTIFIER_ID
        }) {
            let expected = matches!(
                registration.feature.id,
                SYSTEM_MONITOR_ID
                    | AUDIO_MIXER_ID
                    | MICROPHONE_FEATURE_ID
                    | KEEP_AWAKE_ID
                    | SCREEN_LOCK_ID
            );
            assert_eq!(
                registration.enabled, expected,
                "{} follows the Essentials policy",
                registration.feature.id
            );
            assert_eq!(
                configuration
                    .features
                    .get(registration.feature.id)
                    .map(|feature| feature.enabled),
                Some(expected),
                "{} is represented in the applied configuration",
                registration.feature.id
            );
        }
        assert_eq!(
            configuration.features.get("feature.preserved"),
            original_features.get("feature.preserved")
        );
        assert_eq!(
            configuration.features.get(STATUS_NOTIFIER_ID),
            None,
            "presets leave the tray as the user left it"
        );

        runtime
            .undo_preset(&mut configuration, snapshot)
            .expect("preset undo applies");

        assert_eq!(configuration.features, original_features);
    }
}
