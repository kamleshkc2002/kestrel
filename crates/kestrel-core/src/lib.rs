//! UI-agnostic primitives shared by Kestrel services and front ends.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    time::Duration,
};

use serde::{Deserialize, Serialize};

mod keep_awake;
pub use keep_awake::{
    KEEP_AWAKE_MAX, KEEP_AWAKE_MIN, KEEP_AWAKE_PRESETS, KeepAwakeDuration, KeepAwakeDurationError,
};
mod updates;
pub use updates::{InstallAssets, ReleaseInfo, UpdateCheck, UpdatesConfiguration, newest_offer};
mod url_cleanup;
pub use url_cleanup::{
    CleanedUrl, MAX_URL_BYTES, RemovedParam, SiteRule, UrlCleanupConfiguration, UrlCleanupError,
    UrlCleanupErrorKind, UrlRules, UrlSiteConfiguration, clean_url, single_http_link,
};
mod shelf;
pub use shelf::{
    DEFAULT_SHELF_IMAGE_MEGABYTES, DEFAULT_SHELF_MAX_ITEMS, DEFAULT_SHELF_TEXT_MEGABYTES,
    MAX_SHELF_AGE_HOURS, MAX_SHELF_IMAGE_MEGABYTES, MAX_SHELF_MAX_ITEMS, MAX_SHELF_TEXT_MEGABYTES,
    MIN_SHELF_IMAGE_MEGABYTES, MIN_SHELF_MAX_ITEMS, MIN_SHELF_TEXT_MEGABYTES, ShelfAddOutcome,
    ShelfConfiguration, ShelfContent, ShelfError, ShelfItem, ShelfItemKind, ShelfLimits,
    detect_shelf_content, format_size, shelf_content_fits, shelf_evict_index, shelf_expire,
    shelf_find_duplicate, shelf_place,
};
mod window_switcher;
pub use window_switcher::{SwitcherMode, WindowSwitcherSettings};

/// Debug builds run as a separate application: their own bus name, settings,
/// and data, so development never touches an installed release.
pub const DEVELOPMENT_BUILD: bool = cfg!(debug_assertions);

/// GApplication ID, portal app ID, and icon name.
pub const APPLICATION_ID: &str = if DEVELOPMENT_BUILD {
    "io.github.kamleshkc2002.Kestrel.Devel"
} else {
    "io.github.kamleshkc2002.Kestrel"
};

pub const APPLICATION_NAME: &str = if DEVELOPMENT_BUILD {
    "Kestrel (Development)"
} else {
    "Kestrel"
};

/// Directory name under the XDG config and data homes.
pub const DATA_DIRECTORY_NAME: &str = if DEVELOPMENT_BUILD {
    "kestrel-devel"
} else {
    "kestrel"
};

/// The runtime status of a feature on the current Linux session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityStatus {
    Supported,
    Limited { reason: String },
    NeedsPermission { permission: Permission },
    MissingDependency { name: String },
    Unsupported { reason: String },
}

/// A user-facing category of permission or access requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    ScreenCapture,
    GlobalShortcut,
    InputInjection,
    HardwareControl,
    SessionControl,
    DesktopSettings,
    NetworkControl,
    FileDeletion,
    RemovableMedia,
    Camera,
    Notifications,
}
/// Non-sensitive evidence that supports a capability report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityEvidence {
    pub key: String,
    pub value: String,
}

impl CapabilityEvidence {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

/// The current version of Kestrel's non-sensitive configuration schema.
pub const CURRENT_CONFIGURATION_SCHEMA_VERSION: u32 = 5;

pub const MIN_MONITOR_REFRESH_INTERVAL_MILLIS: u64 = 250;
pub const MAX_MONITOR_REFRESH_INTERVAL_MILLIS: u64 = 60_000;
pub const DEFAULT_MONITOR_REFRESH_INTERVAL_MILLIS: u64 = 1_000;
pub const MAX_MONITOR_HISTORY_SAMPLES: u32 = 600;
pub const DEFAULT_MONITOR_HISTORY_SAMPLES: u32 = 120;
/// Tray titles stay short enough for panel hosts.
pub const MAX_TRAY_READOUTS: usize = 3;
pub const MIN_ALERT_SUSTAIN_SAMPLES: u32 = 1;
pub const MAX_ALERT_SUSTAIN_SAMPLES: u32 = 600;
pub const MAX_ALERT_COOLDOWN_SECONDS: u64 = 86_400;
pub const MAX_ALERT_THRESHOLD_PERCENT: f64 = 100.0;
pub const MAX_TEMPERATURE_ALERT_THRESHOLD_CELSIUS: f64 = 150.0;

/// Values above this are software amplification.
pub const UNAMPLIFIED_AUDIO_VOLUME_PERCENT: u8 = 100;
/// The hard cap for amplified playback volume; no command may exceed it.
pub const MAX_AUDIO_BOOST_PERCENT: u8 = 150;
pub const DEFAULT_AUDIO_BOOST_PERCENT: u8 = 130;
pub const DEFAULT_AUDIO_DISCONNECT_VOLUME_PERCENT: u8 = 100;
/// Ranked devices kept per direction.
pub const MAX_AUDIO_PRIORITY_DEVICES: usize = 16;
pub const MAX_MIXER_FAVORITES: usize = 32;
pub const MAX_MIXER_EXCLUSIONS: usize = 32;
pub const MAX_AUDIO_IDENTITY_BYTES: usize = 256;

pub const DEFAULT_CLIPBOARD_MAX_ITEMS: u32 = 100;
pub const MAX_CLIPBOARD_MAX_ITEMS: u32 = 1000;
pub const MIN_CLIPBOARD_ITEM_BYTES: u32 = 1024;
pub const DEFAULT_CLIPBOARD_ITEM_BYTES: u32 = 1024 * 1024;
pub const MAX_CLIPBOARD_ITEM_BYTES: u32 = 16 * 1024 * 1024;
pub const DEFAULT_CLIPBOARD_IMAGE_BYTES: u32 = 4 * 1024 * 1024;
pub const MAX_CLIPBOARD_IMAGE_BYTES: u32 = 64 * 1024 * 1024;
pub const DEFAULT_CLIPBOARD_FILE_ENTRIES: u32 = 64;
pub const MAX_CLIPBOARD_FILE_ENTRIES: u32 = 1024;
pub const DEFAULT_CLIPBOARD_TOTAL_BYTES: u32 = 16 * 1024 * 1024;
pub const MAX_CLIPBOARD_TOTAL_BYTES: u32 = 128 * 1024 * 1024;
pub const DEFAULT_CLIPBOARD_AGE_HOURS: u32 = 24;
pub const MAX_CLIPBOARD_AGE_HOURS: u32 = 24 * 30;
pub const MAX_CLIPBOARD_CLEAR_SECONDS: u64 = 86_400;
/// Default age after which a saved pin is removed from the encrypted store.
pub const DEFAULT_CLIPBOARD_PINNED_MAX_AGE_DAYS: u32 = 90;
/// `0` would be unlimited retention, which validation rejects.
pub const MIN_CLIPBOARD_PINNED_MAX_AGE_DAYS: u32 = 1;
pub const MAX_CLIPBOARD_PINNED_MAX_AGE_DAYS: u32 = 365;
/// Applications that may have their own paste shortcut.
pub const MAX_CLIPBOARD_PASTE_KEY_OVERRIDES: usize = 32;
/// Longest application ID a per-application paste rule accepts.
pub const MAX_CLIPBOARD_PASTE_APP_ID_CHARS: usize = 128;

pub const MIN_SNIPPET_CONTENT_BYTES: u32 = 1;
pub const DEFAULT_SNIPPET_CONTENT_BYTES: u32 = 64 * 1024;
pub const MAX_SNIPPET_CONTENT_BYTES: u32 = 1024 * 1024;
pub const MIN_SNIPPET_NAME_CHARS: usize = 1;
pub const MAX_SNIPPET_NAME_CHARS: usize = 64;
pub const MAX_SNIPPET_FOLDER_CHARS: usize = 64;
pub const MAX_SNIPPET_TRIGGER_CHARS: usize = 32;
pub const MAX_SNIPPET_VARIABLES: usize = 32;
pub const MIN_SNIPPET_CLIPBOARD_BYTES: u32 = 64;
pub const DEFAULT_SNIPPET_CLIPBOARD_BYTES: u32 = 4096;
pub const MAX_SNIPPET_CLIPBOARD_BYTES: u32 = 64 * 1024;
pub const MIN_SNIPPET_INSERT_TIMEOUT_MILLIS: u64 = 250;
pub const DEFAULT_SNIPPET_INSERT_TIMEOUT_MILLIS: u64 = 2_000;
pub const MAX_SNIPPET_INSERT_TIMEOUT_MILLIS: u64 = 10_000;

pub const MIN_COMMAND_RESULTS: u32 = 5;
pub const DEFAULT_COMMAND_RESULTS: u32 = 12;
pub const MAX_COMMAND_RESULTS: u32 = 50;
pub const MAX_COMMAND_FILE_ROOTS: usize = 8;
pub const MAX_COMMAND_FILE_DEPTH: u32 = 4;
pub const MAX_COMMAND_FILE_ENTRIES: u32 = 2000;
pub const MAX_COMMAND_SCRIPTS: usize = 16;
pub const MAX_COMMAND_SCRIPT_ARGS: usize = 16;
pub const MIN_COMMAND_SCRIPT_TIMEOUT_MILLIS: u64 = 250;
pub const DEFAULT_COMMAND_SCRIPT_TIMEOUT_MILLIS: u64 = 5_000;
pub const MAX_COMMAND_SCRIPT_TIMEOUT_MILLIS: u64 = 60_000;
pub const MIN_COMMAND_SCRIPT_OUTPUT_BYTES: u32 = 1024;
pub const DEFAULT_COMMAND_SCRIPT_OUTPUT_BYTES: u32 = 64 * 1024;
pub const MAX_COMMAND_SCRIPT_OUTPUT_BYTES: u32 = 1024 * 1024;
pub const MAX_COMMAND_USAGE_ENTRIES: usize = 200;
pub const MAX_COMMAND_ALIAS_CHARS: usize = 32;
pub const MAX_QUICK_PANEL_FAVORITES: usize = 24;
pub const MAX_QUICK_PANEL_FAVORITE_CHARS: usize = 64;
/// Speed-test transfer bounds; the provider rejects downloads at 100 MB.
pub const MIN_SPEED_TEST_DOWNLOAD_MEGABYTES: u32 = 1;
pub const DEFAULT_SPEED_TEST_DOWNLOAD_MEGABYTES: u32 = 25;
pub const MAX_SPEED_TEST_DOWNLOAD_MEGABYTES: u32 = 90;
pub const DEFAULT_SPEED_TEST_UPLOAD_MEGABYTES: u32 = 10;
pub const MAX_SPEED_TEST_UPLOAD_MEGABYTES: u32 = 25;
pub const MIN_SPEED_TEST_TIMEOUT_SECONDS: u32 = 5;
pub const DEFAULT_SPEED_TEST_TIMEOUT_SECONDS: u32 = 30;
pub const MAX_SPEED_TEST_TIMEOUT_SECONDS: u32 = 120;
pub const SPEED_TEST_BYTES_PER_MEGABYTE: u64 = 1_000_000;

pub const DEFAULT_CAPTURE_MAX_ENTRIES: u32 = 30;
pub const MAX_CAPTURE_MAX_ENTRIES: u32 = 200;
pub const DEFAULT_CAPTURE_MAX_TOTAL_MEGABYTES: u32 = 256;
pub const MAX_CAPTURE_MAX_TOTAL_MEGABYTES: u32 = 2048;
pub const DEFAULT_CAPTURE_MAX_AGE_HOURS: u32 = 168;
pub const MAX_CAPTURE_MAX_AGE_HOURS: u32 = 720;
pub const CAPTURE_BYTES_PER_MEGABYTE: u64 = 1_048_576;
pub const MIN_SCRATCHPAD_MAX_NOTES: u32 = 1;
pub const DEFAULT_SCRATCHPAD_MAX_NOTES: u32 = 20;
pub const MAX_SCRATCHPAD_MAX_NOTES: u32 = 50;
pub const MIN_SCRATCHPAD_NOTE_BYTES: u32 = 1024;
pub const DEFAULT_SCRATCHPAD_NOTE_BYTES: u32 = 256 * 1024;
pub const MAX_SCRATCHPAD_NOTE_BYTES: u32 = 1024 * 1024;
pub const MAX_SCRATCHPAD_AGE_DAYS: u32 = 365;
pub const MIN_LOG_RETENTION_DAYS: u32 = 1;
pub const DEFAULT_LOG_RETENTION_DAYS: u32 = 7;
pub const MAX_LOG_RETENTION_DAYS: u32 = 30;
pub const MIN_LOG_TOTAL_MEGABYTES: u32 = 1;
pub const DEFAULT_LOG_TOTAL_MEGABYTES: u32 = 20;
pub const MAX_LOG_TOTAL_MEGABYTES: u32 = 100;

pub const MIN_PROCESS_REFRESH_MILLIS: u32 = 1_000;
pub const DEFAULT_PROCESS_REFRESH_MILLIS: u32 = 2_000;
pub const MAX_PROCESS_REFRESH_MILLIS: u32 = 10_000;
pub const MIN_PROCESS_ROWS: u32 = 10;
pub const DEFAULT_PROCESS_ROWS: u32 = 100;
pub const MAX_PROCESS_ROWS: u32 = 500;

pub const DEFAULT_OCR_LANGUAGE: &str = "eng";
pub const MIN_OCR_TIMEOUT_SECONDS: u32 = 5;
pub const DEFAULT_OCR_TIMEOUT_SECONDS: u32 = 30;
pub const MAX_OCR_TIMEOUT_SECONDS: u32 = 120;

pub const MIN_RECORDING_FRAMERATE: u32 = 10;
pub const DEFAULT_RECORDING_FRAMERATE: u32 = 30;
pub const MAX_RECORDING_FRAMERATE: u32 = 60;

pub const MAX_SHORTCUT_BINDINGS: usize = 32;
pub const MAX_SHORTCUT_COMMAND_CHARS: usize = 64;

pub const MIN_COMMAND_QUERY_CHARS: usize = 1;

/// One user-configured local script action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandScriptConfiguration {
    pub name: String,
    /// An absolute path or a bare executable name resolved on `PATH`.
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_command_script_timeout")]
    pub timeout_millis: u64,
    #[serde(default = "default_command_script_output")]
    pub output_bytes: u32,
}

fn default_command_script_timeout() -> u64 {
    DEFAULT_COMMAND_SCRIPT_TIMEOUT_MILLIS
}

fn default_command_script_output() -> u32 {
    DEFAULT_COMMAND_SCRIPT_OUTPUT_BYTES
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct QuickPanelConfiguration {
    #[serde(default)]
    pub favorites: Vec<String>,
}

impl QuickPanelConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if self.favorites.len() > MAX_QUICK_PANEL_FAVORITES {
            return Err(ConfigurationError::TooManyQuickPanelFavorites {
                favorites: self.favorites.len(),
            });
        }
        let mut seen = BTreeSet::new();
        for favorite in &self.favorites {
            let valid = !favorite.is_empty()
                && favorite.chars().count() <= MAX_QUICK_PANEL_FAVORITE_CHARS
                && favorite.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || b".-_".contains(&byte)
                });
            if !valid {
                return Err(ConfigurationError::InvalidQuickPanelFavorite {
                    favorite: favorite.clone(),
                });
            }
            if !seen.insert(favorite) {
                return Err(ConfigurationError::DuplicateQuickPanelFavorite {
                    favorite: favorite.clone(),
                });
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandBarConfiguration {
    #[serde(default = "default_command_results")]
    pub max_results: u32,
    /// Applications, windows, files, and emoji are opt-in; the bar centres on
    /// Kestrel's own actions.
    #[serde(default)]
    pub enable_applications: bool,
    #[serde(default)]
    pub enable_windows: bool,
    #[serde(default = "default_true")]
    pub enable_clipboard: bool,
    /// File search is limited to the configured roots.
    #[serde(default)]
    pub enable_files: bool,
    #[serde(default = "default_true")]
    pub enable_scripts: bool,
    #[serde(default)]
    pub enable_emoji: bool,
    #[serde(default)]
    pub file_roots: Vec<String>,
    #[serde(default)]
    pub scripts: Vec<CommandScriptConfiguration>,
}

fn default_command_results() -> u32 {
    DEFAULT_COMMAND_RESULTS
}

impl Default for CommandBarConfiguration {
    fn default() -> Self {
        Self {
            max_results: DEFAULT_COMMAND_RESULTS,
            enable_applications: false,
            enable_files: false,
            enable_scripts: true,
            enable_windows: false,
            enable_clipboard: true,
            enable_emoji: false,
            file_roots: Vec::new(),
            scripts: Vec::new(),
        }
    }
}

impl CommandBarConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if !(MIN_COMMAND_RESULTS..=MAX_COMMAND_RESULTS).contains(&self.max_results) {
            return Err(ConfigurationError::InvalidCommandResults {
                results: self.max_results,
            });
        }
        if self.enable_files && self.file_roots.is_empty() {
            return Err(ConfigurationError::MissingCommandFileRoot);
        }
        if self.file_roots.len() > MAX_COMMAND_FILE_ROOTS {
            return Err(ConfigurationError::TooManyCommandFileRoots {
                roots: self.file_roots.len(),
            });
        }
        let mut seen_roots: Vec<&str> = Vec::new();
        for root in &self.file_roots {
            let trimmed = root.trim();
            if trimmed.is_empty() || !trimmed.starts_with('/') {
                return Err(ConfigurationError::InvalidCommandFileRoot { root: root.clone() });
            }
            if seen_roots.contains(&trimmed) {
                return Err(ConfigurationError::DuplicateCommandFileRoot {
                    root: trimmed.to_string(),
                });
            }
            seen_roots.push(trimmed);
        }
        if self.scripts.len() > MAX_COMMAND_SCRIPTS {
            return Err(ConfigurationError::TooManyCommandScripts {
                scripts: self.scripts.len(),
            });
        }
        let mut seen_scripts: Vec<&str> = Vec::new();
        for script in &self.scripts {
            script.validate()?;
            let name = script.name.trim();
            if seen_scripts.contains(&name) {
                return Err(ConfigurationError::DuplicateCommandScriptName {
                    name: name.to_string(),
                });
            }
            seen_scripts.push(name);
        }
        Ok(())
    }
}

impl CommandScriptConfiguration {
    /// Validates one script, so a loader can drop just the malformed entry.
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > MAX_COMMAND_ALIAS_CHARS {
            return Err(ConfigurationError::InvalidCommandScriptName {
                name: self.name.clone(),
            });
        }
        let executable = self.executable.trim();
        let bare_name = !executable.is_empty() && !executable.contains('/');
        if executable.is_empty() || ((!executable.starts_with('/')) && !bare_name) {
            return Err(ConfigurationError::InvalidCommandScriptExecutable {
                executable: self.executable.clone(),
            });
        }
        if self.args.len() > MAX_COMMAND_SCRIPT_ARGS {
            return Err(ConfigurationError::InvalidCommandScriptArgs {
                name: name.to_string(),
            });
        }
        if !(MIN_COMMAND_SCRIPT_TIMEOUT_MILLIS..=MAX_COMMAND_SCRIPT_TIMEOUT_MILLIS)
            .contains(&self.timeout_millis)
        {
            return Err(ConfigurationError::InvalidCommandScriptTimeout {
                name: name.to_string(),
                millis: self.timeout_millis,
            });
        }
        if !(MIN_COMMAND_SCRIPT_OUTPUT_BYTES..=MAX_COMMAND_SCRIPT_OUTPUT_BYTES)
            .contains(&self.output_bytes)
        {
            return Err(ConfigurationError::InvalidCommandScriptOutput {
                name: name.to_string(),
                bytes: self.output_bytes,
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AppearancePreference {
    #[default]
    System,
    Light,
    Dark,
}

/// What the window's close button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CloseAction {
    /// Ask on the first close, then remember which action was chosen.
    #[default]
    Ask,
    /// Minimize the window; Kestrel keeps running in the taskbar.
    Minimize,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UiConfiguration {
    #[serde(default)]
    pub appearance: AppearancePreference,
    #[serde(default)]
    pub close_action: CloseAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupConfiguration {
    #[serde(default)]
    pub autostart: bool,
    /// After an update that changes a feature in use, Overview offers its notes.
    #[serde(default = "default_true")]
    pub whats_new: bool,
}

impl Default for StartupConfiguration {
    fn default() -> Self {
        Self {
            autostart: false,
            whats_new: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CostLevel {
    #[default]
    None,
    Low,
    Moderate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ResourceCost {
    #[serde(default)]
    pub idle: CostLevel,
    #[serde(default)]
    pub interaction: CostLevel,
    #[serde(default)]
    pub polling: CostLevel,
}

impl ResourceCost {
    pub const fn new(idle: CostLevel, interaction: CostLevel, polling: CostLevel) -> Self {
        Self {
            idle,
            interaction,
            polling,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FeatureConfiguration {
    #[serde(default)]
    pub enabled: bool,
}

/// An exact, reversible copy of the complete feature preference map.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FeatureConfigurationSnapshot {
    pub features: BTreeMap<String, FeatureConfiguration>,
}

/// Versioned, portable application configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplicationConfiguration {
    /// The schema version from which the configuration was loaded.
    pub schema_version: u32,
    /// Preferences keyed by stable, namespaced feature IDs.
    #[serde(default)]
    pub features: BTreeMap<String, FeatureConfiguration>,
    #[serde(default)]
    pub ui: UiConfiguration,
    #[serde(default)]
    pub startup: StartupConfiguration,
    #[serde(default)]
    pub updates: UpdatesConfiguration,
    #[serde(default)]
    pub monitoring: MonitorConfiguration,
    #[serde(default)]
    pub audio: AudioConfiguration,
    #[serde(default)]
    pub speed_test: SpeedTestConfiguration,
    #[serde(default)]
    pub capture: CaptureConfiguration,
    #[serde(default)]
    pub processes: ProcessConfiguration,
    #[serde(default)]
    pub screen_tools: ScreenToolsConfiguration,
    #[serde(default)]
    pub shortcuts: ShortcutConfiguration,
    #[serde(default)]
    pub clipboard: ClipboardConfiguration,
    #[serde(default)]
    pub url_cleanup: UrlCleanupConfiguration,
    #[serde(default)]
    pub snippets: SnippetConfiguration,
    #[serde(default)]
    pub quick_panel: QuickPanelConfiguration,
    #[serde(default)]
    pub command_bar: CommandBarConfiguration,
    #[serde(default)]
    pub scratchpad: ScratchpadConfiguration,
    #[serde(default)]
    pub recording: RecordingConfiguration,
    #[serde(default)]
    pub logging: LoggingConfiguration,
    #[serde(default)]
    pub overlay: OverlayConfiguration,
    #[serde(default)]
    pub shelf: ShelfConfiguration,
    #[serde(default)]
    pub window_switcher: WindowSwitcherSettings,
}

impl Default for ApplicationConfiguration {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_CONFIGURATION_SCHEMA_VERSION,
            features: BTreeMap::new(),
            ui: UiConfiguration::default(),
            startup: StartupConfiguration::default(),
            updates: UpdatesConfiguration::default(),
            monitoring: MonitorConfiguration::default(),
            audio: AudioConfiguration::default(),
            speed_test: SpeedTestConfiguration::default(),
            capture: CaptureConfiguration::default(),
            processes: ProcessConfiguration::default(),
            screen_tools: ScreenToolsConfiguration::default(),
            shortcuts: ShortcutConfiguration::default(),
            clipboard: ClipboardConfiguration::default(),
            url_cleanup: UrlCleanupConfiguration::default(),
            snippets: SnippetConfiguration::default(),
            quick_panel: QuickPanelConfiguration::default(),
            command_bar: CommandBarConfiguration::default(),
            scratchpad: ScratchpadConfiguration::default(),
            recording: RecordingConfiguration::default(),
            logging: LoggingConfiguration::default(),
            overlay: OverlayConfiguration::default(),
            shelf: ShelfConfiguration::default(),
            window_switcher: WindowSwitcherSettings::default(),
        }
    }
}

impl ApplicationConfiguration {
    pub fn feature_enabled(&self, feature_id: &str) -> bool {
        self.features
            .get(feature_id)
            .is_some_and(|configuration| configuration.enabled)
    }

    pub fn set_feature_enabled(
        &mut self,
        feature_id: impl Into<String>,
        enabled: bool,
    ) -> Result<(), ConfigurationError> {
        let feature_id = feature_id.into();
        validate_feature_id(&feature_id)?;
        self.features
            .insert(feature_id, FeatureConfiguration { enabled });
        Ok(())
    }

    /// Captures every entry with separate absent and disabled states.
    pub fn snapshot_features(&self) -> FeatureConfigurationSnapshot {
        FeatureConfigurationSnapshot {
            features: self.features.clone(),
        }
    }

    pub fn restore_feature_snapshot(&mut self, snapshot: FeatureConfigurationSnapshot) {
        self.features = snapshot.features;
    }

    pub fn restore_features(&mut self, snapshot: &FeatureConfigurationSnapshot) {
        self.features = snapshot.features.clone();
    }

    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if self.schema_version != CURRENT_CONFIGURATION_SCHEMA_VERSION {
            return Err(ConfigurationError::UnsupportedSchemaVersion {
                version: self.schema_version,
            });
        }

        for feature_id in self.features.keys() {
            validate_feature_id(feature_id)?;
        }
        self.audio.validate()?;
        self.speed_test.validate()?;
        self.capture.validate()?;
        self.processes.validate()?;
        self.screen_tools.validate()?;
        self.shortcuts.validate()?;
        self.clipboard.validate()?;
        self.snippets.validate()?;
        self.quick_panel.validate()?;
        self.scratchpad.validate()?;
        self.recording.validate()?;
        self.logging.validate()?;
        self.command_bar.validate()?;
        self.overlay.validate()?;
        self.shelf.validate()?;

        let refresh_interval_millis = self.monitoring.refresh_interval_millis;
        if !(MIN_MONITOR_REFRESH_INTERVAL_MILLIS..=MAX_MONITOR_REFRESH_INTERVAL_MILLIS)
            .contains(&refresh_interval_millis)
        {
            return Err(ConfigurationError::InvalidMonitorRefreshInterval {
                millis: refresh_interval_millis,
            });
        }

        let history_samples = self.monitoring.history_samples;
        if history_samples == 0 || history_samples > MAX_MONITOR_HISTORY_SAMPLES {
            return Err(ConfigurationError::InvalidMonitorHistorySamples {
                samples: history_samples,
            });
        }

        let mut readouts = BTreeSet::new();
        if self.monitoring.readouts.is_empty()
            || self
                .monitoring
                .readouts
                .iter()
                .any(|readout| !readouts.insert(*readout))
        {
            return Err(ConfigurationError::DuplicateMonitorReadout);
        }
        let mut tray = BTreeSet::new();
        if self.monitoring.tray_readouts.len() > MAX_TRAY_READOUTS
            || self
                .monitoring
                .tray_readouts
                .iter()
                .any(|readout| !tray.insert(*readout))
        {
            return Err(ConfigurationError::InvalidTrayReadouts);
        }

        for kind in AlertKind::ALL {
            let rule = self.monitoring.alerts.rule(kind);
            let maximum = match kind {
                AlertKind::Temperature => MAX_TEMPERATURE_ALERT_THRESHOLD_CELSIUS,
                AlertKind::Cpu | AlertKind::Memory | AlertKind::Disk | AlertKind::Battery => {
                    MAX_ALERT_THRESHOLD_PERCENT
                }
            };
            if !rule.threshold.is_finite() || rule.threshold <= 0.0 || rule.threshold > maximum {
                return Err(ConfigurationError::InvalidAlertThreshold {
                    kind,
                    threshold: rule.threshold,
                });
            }
            if !(MIN_ALERT_SUSTAIN_SAMPLES..=MAX_ALERT_SUSTAIN_SAMPLES)
                .contains(&rule.sustain_samples)
            {
                return Err(ConfigurationError::InvalidAlertSustainSamples {
                    kind,
                    samples: rule.sustain_samples,
                });
            }
            if rule.cooldown_seconds > MAX_ALERT_COOLDOWN_SECONDS {
                return Err(ConfigurationError::InvalidAlertCooldown {
                    kind,
                    seconds: rule.cooldown_seconds,
                });
            }
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorReadout {
    Cpu,
    Memory,
    Swap,
    Disk,
    Network,
    Temperature,
    Battery,
    Gpu,
}

impl MonitorReadout {
    pub const ALL: [MonitorReadout; 8] = [
        MonitorReadout::Cpu,
        MonitorReadout::Memory,
        MonitorReadout::Swap,
        MonitorReadout::Disk,
        MonitorReadout::Network,
        MonitorReadout::Temperature,
        MonitorReadout::Battery,
        MonitorReadout::Gpu,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Swap => "Swap",
            Self::Disk => "Disk",
            Self::Network => "Network",
            Self::Temperature => "Temperature",
            Self::Battery => "Battery",
            Self::Gpu => "GPU",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    Cpu,
    Temperature,
    Memory,
    Disk,
    Battery,
}

impl AlertKind {
    pub const ALL: [AlertKind; 5] = [
        AlertKind::Cpu,
        AlertKind::Temperature,
        AlertKind::Memory,
        AlertKind::Disk,
        AlertKind::Battery,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Temperature => "Temperature",
            Self::Memory => "Memory",
            Self::Disk => "Disk",
            Self::Battery => "Battery",
        }
    }

    pub const fn unit(self) -> &'static str {
        match self {
            Self::Temperature => "°C",
            Self::Cpu | Self::Memory | Self::Disk | Self::Battery => "%",
        }
    }

    pub const fn alerts_above(self) -> bool {
        !matches!(self, Self::Battery)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertRuleConfiguration {
    pub enabled: bool,
    pub threshold: f64,
    pub sustain_samples: u32,
    pub cooldown_seconds: u64,
}

impl AlertRuleConfiguration {
    pub const fn new(
        enabled: bool,
        threshold: f64,
        sustain_samples: u32,
        cooldown_seconds: u64,
    ) -> Self {
        Self {
            enabled,
            threshold,
            sustain_samples,
            cooldown_seconds,
        }
    }
}

impl Default for AlertRuleConfiguration {
    fn default() -> Self {
        Self::new(true, 90.0, 5, 900)
    }
}

// Validation rejects non-finite values.
impl Eq for AlertRuleConfiguration {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorAlertConfiguration {
    pub cpu: AlertRuleConfiguration,
    pub temperature: AlertRuleConfiguration,
    pub memory: AlertRuleConfiguration,
    pub disk: AlertRuleConfiguration,
    pub battery: AlertRuleConfiguration,
}

impl MonitorAlertConfiguration {
    pub fn rule(&self, kind: AlertKind) -> &AlertRuleConfiguration {
        match kind {
            AlertKind::Cpu => &self.cpu,
            AlertKind::Temperature => &self.temperature,
            AlertKind::Memory => &self.memory,
            AlertKind::Disk => &self.disk,
            AlertKind::Battery => &self.battery,
        }
    }

    pub fn rule_mut(&mut self, kind: AlertKind) -> &mut AlertRuleConfiguration {
        match kind {
            AlertKind::Cpu => &mut self.cpu,
            AlertKind::Temperature => &mut self.temperature,
            AlertKind::Memory => &mut self.memory,
            AlertKind::Disk => &mut self.disk,
            AlertKind::Battery => &mut self.battery,
        }
    }
}

impl Default for MonitorAlertConfiguration {
    fn default() -> Self {
        Self {
            cpu: AlertRuleConfiguration::new(true, 90.0, 5, 900),
            // Brief spikes are normal for chips; only a minute of heat alerts.
            temperature: AlertRuleConfiguration::new(true, 90.0, 60, 900),
            memory: AlertRuleConfiguration::new(true, 90.0, 5, 900),
            disk: AlertRuleConfiguration::new(true, 90.0, 3, 3_600),
            battery: AlertRuleConfiguration::new(true, 15.0, 1, 900),
        }
    }
}

impl Eq for MonitorAlertConfiguration {}

/// Unit for network rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkRateUnit {
    /// Binary byte multiples per second (KiB/s).
    #[default]
    Bytes,
    /// Decimal bit multiples per second (Mbit/s).
    Bits,
}

impl NetworkRateUnit {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bytes => "Bytes per second",
            Self::Bits => "Bits per second",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorConfiguration {
    pub refresh_interval_millis: u64,
    pub history_samples: u32,
    pub readouts: Vec<MonitorReadout>,
    pub alerts: MonitorAlertConfiguration,
    #[serde(default)]
    pub network_rate_unit: NetworkRateUnit,
    /// Lists each logical CPU's load under the CPU readout.
    #[serde(default)]
    pub per_core_cpu: bool,
    /// Readouts shown in the tray title and tooltip, at most [`MAX_TRAY_READOUTS`].
    #[serde(default)]
    pub tray_readouts: Vec<MonitorReadout>,
}

impl Default for MonitorConfiguration {
    fn default() -> Self {
        Self {
            refresh_interval_millis: DEFAULT_MONITOR_REFRESH_INTERVAL_MILLIS,
            history_samples: DEFAULT_MONITOR_HISTORY_SAMPLES,
            readouts: MonitorReadout::ALL.to_vec(),
            alerts: MonitorAlertConfiguration::default(),
            network_rate_unit: NetworkRateUnit::default(),
            per_core_cpu: false,
            tray_readouts: Vec::new(),
        }
    }
}

impl MonitorConfiguration {
    /// How long a reading must stay past `kind`'s threshold, at the sample rate.
    pub fn alert_sustain(&self, kind: AlertKind) -> Duration {
        sustain_duration(
            self.alerts.rule(kind).sustain_samples,
            self.refresh_interval_millis,
        )
    }

    /// Stores `duration` as the nearest sample count within the sustain bounds.
    pub fn set_alert_sustain(&mut self, kind: AlertKind, duration: Duration) {
        self.alerts.rule_mut(kind).sustain_samples =
            sustain_samples(duration, self.refresh_interval_millis);
    }
}

/// The time `samples` consecutive readings span at `refresh_interval_millis`.
pub fn sustain_duration(samples: u32, refresh_interval_millis: u64) -> Duration {
    Duration::from_millis(u64::from(samples).saturating_mul(refresh_interval_millis))
}

/// Samples needed to cover `duration`, rounded up and kept within the sustain
/// bounds; a zero duration alerts on the first reading.
pub fn sustain_samples(duration: Duration, refresh_interval_millis: u64) -> u32 {
    let interval = u128::from(refresh_interval_millis.max(1));
    let samples = duration.as_millis().div_ceil(interval);
    u32::try_from(samples)
        .unwrap_or(u32::MAX)
        .clamp(MIN_ALERT_SUSTAIN_SAMPLES, MAX_ALERT_SUSTAIN_SAMPLES)
}

/// A byte size in binary units.
pub fn format_bytes(bytes: f64) -> String {
    scaled(bytes, 1024.0, &["B", "KiB", "MiB", "GiB", "TiB"])
}

/// Scales into the largest unit whose rounded value stays below `base`.
pub fn scaled(value: f64, base: f64, units: &[&str]) -> String {
    if !value.is_finite() || value < 0.0 {
        return "Unavailable".to_owned();
    }
    let rounded = |value: f64, unit: usize| {
        if unit == 0 {
            value.round()
        } else {
            (value * 10.0).round() / 10.0
        }
    };
    let mut value = value;
    let mut unit = 0;
    while rounded(value, unit) >= base && unit + 1 < units.len() {
        value /= base;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", units[unit])
    } else {
        format!("{value:.1} {}", units[unit])
    }
}

/// How a master output switch treats streams that are already playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioOutputSwitch {
    #[default]
    DefaultOutput,
    AllStreams,
}

impl AudioOutputSwitch {
    pub const fn label(self) -> &'static str {
        match self {
            Self::DefaultOutput => "Default output only",
            Self::AllStreams => "Move all streams",
        }
    }
}

/// What Kestrel does to a stream whose output device disappears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioDisconnectPolicy {
    #[default]
    PreserveVolume,
    ResetVolume,
}

impl AudioDisconnectPolicy {
    pub const fn label(self) -> &'static str {
        match self {
            Self::PreserveVolume => "Keep the stream volume",
            Self::ResetVolume => "Reset to the configured volume",
        }
    }
}

/// User intent for the PulseAudio-compatible mixer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioConfiguration {
    #[serde(default = "default_audio_boost_percent")]
    pub boost_percent: u8,
    #[serde(default)]
    pub output_switch: AudioOutputSwitch,
    #[serde(default)]
    pub disconnect_policy: AudioDisconnectPolicy,
    #[serde(default = "default_audio_disconnect_volume_percent")]
    pub disconnect_volume_percent: u8,
    #[serde(default)]
    pub include_inactive_streams: bool,
    /// Output device names, most preferred first.
    #[serde(default)]
    pub output_priority: Vec<String>,
    /// Select the highest-ranked connected output as devices come and go.
    #[serde(default)]
    pub follow_output_priority: bool,
    /// Input device names, most preferred first.
    #[serde(default)]
    pub input_priority: Vec<String>,
    #[serde(default)]
    pub follow_input_priority: bool,
    /// Pinned mixer applications by stable identity, in display order.
    #[serde(default)]
    pub mixer_favorites: Vec<String>,
    /// Applications left out of mixer control by stable identity.
    #[serde(default)]
    pub excluded_apps: Vec<String>,
}

fn default_audio_boost_percent() -> u8 {
    DEFAULT_AUDIO_BOOST_PERCENT
}

fn default_audio_disconnect_volume_percent() -> u8 {
    DEFAULT_AUDIO_DISCONNECT_VOLUME_PERCENT
}

impl Default for AudioConfiguration {
    fn default() -> Self {
        Self {
            boost_percent: DEFAULT_AUDIO_BOOST_PERCENT,
            output_switch: AudioOutputSwitch::default(),
            disconnect_policy: AudioDisconnectPolicy::default(),
            disconnect_volume_percent: DEFAULT_AUDIO_DISCONNECT_VOLUME_PERCENT,
            include_inactive_streams: false,
            output_priority: Vec::new(),
            follow_output_priority: false,
            input_priority: Vec::new(),
            follow_input_priority: false,
            mixer_favorites: Vec::new(),
            excluded_apps: Vec::new(),
        }
    }
}

impl AudioConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if !(UNAMPLIFIED_AUDIO_VOLUME_PERCENT..=MAX_AUDIO_BOOST_PERCENT)
            .contains(&self.boost_percent)
        {
            return Err(ConfigurationError::InvalidAudioBoostPercent {
                percent: self.boost_percent,
            });
        }
        if self.disconnect_volume_percent > UNAMPLIFIED_AUDIO_VOLUME_PERCENT {
            return Err(ConfigurationError::InvalidAudioDisconnectVolumePercent {
                percent: self.disconnect_volume_percent,
            });
        }
        for (field, list, limit) in [
            (
                "output_priority",
                &self.output_priority,
                MAX_AUDIO_PRIORITY_DEVICES,
            ),
            (
                "input_priority",
                &self.input_priority,
                MAX_AUDIO_PRIORITY_DEVICES,
            ),
            (
                "mixer_favorites",
                &self.mixer_favorites,
                MAX_MIXER_FAVORITES,
            ),
            ("excluded_apps", &self.excluded_apps, MAX_MIXER_EXCLUSIONS),
        ] {
            if !valid_audio_identity_list(list, limit) {
                return Err(ConfigurationError::InvalidAudioList { field });
            }
        }
        Ok(())
    }
}

/// Device names or application identities: at most `limit` unique entries of
/// 1–256 bytes without control characters.
pub fn valid_audio_identity_list(list: &[String], limit: usize) -> bool {
    list.len() <= limit
        && list.iter().enumerate().all(|(index, entry)| {
            (1..=MAX_AUDIO_IDENTITY_BYTES).contains(&entry.len())
                && !entry.chars().any(char::is_control)
                && !list[..index].contains(entry)
        })
}

/// Position of a stream's resolved application identity in an ordered
/// identity list, shared by pinned applications and mixer exclusions.
pub fn audio_identity_position(identity: Option<&str>, list: &[String]) -> Option<usize> {
    let identity = identity?;
    list.iter().position(|entry| entry == identity)
}

/// User intent for the on-demand, bounded network speed test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeedTestConfiguration {
    #[serde(default = "default_speed_test_download_megabytes")]
    pub download_megabytes: u32,
    #[serde(default = "default_speed_test_upload_megabytes")]
    pub upload_megabytes: u32,
    #[serde(default = "default_speed_test_timeout_seconds")]
    pub timeout_seconds: u32,
}

fn default_speed_test_download_megabytes() -> u32 {
    DEFAULT_SPEED_TEST_DOWNLOAD_MEGABYTES
}

fn default_speed_test_upload_megabytes() -> u32 {
    DEFAULT_SPEED_TEST_UPLOAD_MEGABYTES
}

fn default_speed_test_timeout_seconds() -> u32 {
    DEFAULT_SPEED_TEST_TIMEOUT_SECONDS
}

impl Default for SpeedTestConfiguration {
    fn default() -> Self {
        Self {
            download_megabytes: DEFAULT_SPEED_TEST_DOWNLOAD_MEGABYTES,
            upload_megabytes: DEFAULT_SPEED_TEST_UPLOAD_MEGABYTES,
            timeout_seconds: DEFAULT_SPEED_TEST_TIMEOUT_SECONDS,
        }
    }
}

impl SpeedTestConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if !(MIN_SPEED_TEST_DOWNLOAD_MEGABYTES..=MAX_SPEED_TEST_DOWNLOAD_MEGABYTES)
            .contains(&self.download_megabytes)
        {
            return Err(ConfigurationError::InvalidSpeedTestDownloadMegabytes {
                megabytes: self.download_megabytes,
            });
        }
        if self.upload_megabytes > MAX_SPEED_TEST_UPLOAD_MEGABYTES {
            return Err(ConfigurationError::InvalidSpeedTestUploadMegabytes {
                megabytes: self.upload_megabytes,
            });
        }
        if !(MIN_SPEED_TEST_TIMEOUT_SECONDS..=MAX_SPEED_TEST_TIMEOUT_SECONDS)
            .contains(&self.timeout_seconds)
        {
            return Err(ConfigurationError::InvalidSpeedTestTimeoutSeconds {
                seconds: self.timeout_seconds,
            });
        }
        Ok(())
    }
}

/// Follow-up performed after a successful screenshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureAfterScreenshot {
    #[default]
    Notify,
    Edit,
    Nothing,
}

impl CaptureAfterScreenshot {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Notify => "Show a notification",
            Self::Edit => "Open the editor",
            Self::Nothing => "Do nothing",
        }
    }
}

/// Bounds for the recent-capture history; every limit is at least one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureConfiguration {
    #[serde(default = "default_capture_max_entries")]
    pub max_entries: u32,
    #[serde(default = "default_capture_max_total_megabytes")]
    pub max_total_megabytes: u32,
    #[serde(default = "default_capture_max_age_hours")]
    pub max_age_hours: u32,
    #[serde(default)]
    pub after_screenshot: CaptureAfterScreenshot,
}

fn default_capture_max_entries() -> u32 {
    DEFAULT_CAPTURE_MAX_ENTRIES
}

fn default_capture_max_total_megabytes() -> u32 {
    DEFAULT_CAPTURE_MAX_TOTAL_MEGABYTES
}

fn default_capture_max_age_hours() -> u32 {
    DEFAULT_CAPTURE_MAX_AGE_HOURS
}

impl Default for CaptureConfiguration {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_CAPTURE_MAX_ENTRIES,
            max_total_megabytes: DEFAULT_CAPTURE_MAX_TOTAL_MEGABYTES,
            max_age_hours: DEFAULT_CAPTURE_MAX_AGE_HOURS,
            after_screenshot: CaptureAfterScreenshot::default(),
        }
    }
}

impl CaptureConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if !(1..=MAX_CAPTURE_MAX_ENTRIES).contains(&self.max_entries) {
            return Err(ConfigurationError::InvalidCaptureMaxEntries {
                entries: self.max_entries,
            });
        }
        if !(1..=MAX_CAPTURE_MAX_TOTAL_MEGABYTES).contains(&self.max_total_megabytes) {
            return Err(ConfigurationError::InvalidCaptureTotalMegabytes {
                megabytes: self.max_total_megabytes,
            });
        }
        if !(1..=MAX_CAPTURE_MAX_AGE_HOURS).contains(&self.max_age_hours) {
            return Err(ConfigurationError::InvalidCaptureAgeHours {
                hours: self.max_age_hours,
            });
        }
        Ok(())
    }

    pub const fn max_total_bytes(&self) -> u64 {
        self.max_total_megabytes as u64 * CAPTURE_BYTES_PER_MEGABYTE
    }
}

/// Limits for private scratchpad notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScratchpadConfiguration {
    #[serde(default = "default_scratchpad_max_notes")]
    pub max_notes: u32,
    #[serde(default = "default_scratchpad_note_bytes")]
    pub max_note_bytes: u32,
    #[serde(default)]
    pub max_age_days: u32,
}

fn default_scratchpad_max_notes() -> u32 {
    DEFAULT_SCRATCHPAD_MAX_NOTES
}
fn default_scratchpad_note_bytes() -> u32 {
    DEFAULT_SCRATCHPAD_NOTE_BYTES
}

impl Default for ScratchpadConfiguration {
    fn default() -> Self {
        Self {
            max_notes: DEFAULT_SCRATCHPAD_MAX_NOTES,
            max_note_bytes: DEFAULT_SCRATCHPAD_NOTE_BYTES,
            max_age_days: 0,
        }
    }
}

impl ScratchpadConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if !(MIN_SCRATCHPAD_MAX_NOTES..=MAX_SCRATCHPAD_MAX_NOTES).contains(&self.max_notes) {
            return Err(ConfigurationError::InvalidScratchpadMaxNotes {
                notes: self.max_notes,
            });
        }
        if !(MIN_SCRATCHPAD_NOTE_BYTES..=MAX_SCRATCHPAD_NOTE_BYTES).contains(&self.max_note_bytes) {
            return Err(ConfigurationError::InvalidScratchpadNoteBytes {
                bytes: self.max_note_bytes,
            });
        }
        if self.max_age_days > MAX_SCRATCHPAD_AGE_DAYS {
            return Err(ConfigurationError::InvalidScratchpadAgeDays {
                days: self.max_age_days,
            });
        }
        Ok(())
    }
}

/// The lowest percentage the critical accessory level may take.
pub const MIN_ACCESSORY_CRITICAL_LEVEL: u8 = 1;
/// The highest percentage the warning accessory level may take.
pub const MAX_ACCESSORY_WARNING_LEVEL: u8 = 50;
/// The highest critical level, one below the warning ceiling.
pub const MAX_ACCESSORY_CRITICAL_LEVEL: u8 = MAX_ACCESSORY_WARNING_LEVEL - 1;
/// The warning level shown while no configuration is loaded.
pub const DEFAULT_ACCESSORY_WARNING_LEVEL: u8 = 20;
/// The critical level shown while no configuration is loaded.
pub const DEFAULT_ACCESSORY_CRITICAL_LEVEL: u8 = 10;

/// Whether the accessory levels are bounded and ordered.
pub fn accessory_levels_valid(critical: u8, warning: u8) -> bool {
    (MIN_ACCESSORY_CRITICAL_LEVEL..=MAX_ACCESSORY_CRITICAL_LEVEL).contains(&critical)
        && warning <= MAX_ACCESSORY_WARNING_LEVEL
        && critical < warning
}

/// Which modules the status overlay shows while each has something active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayConfiguration {
    /// A muted indicator while every microphone input is muted.
    #[serde(default = "default_true")]
    pub microphone: bool,
    /// The running time and pause and stop controls while a recording runs.
    #[serde(default = "default_true")]
    pub recording: bool,
    /// Each active monitoring alert with its reading.
    #[serde(default = "default_true")]
    pub alerts: bool,
    /// The output type, level, and mute while the output volume or mute changes.
    #[serde(default = "default_true")]
    pub volume: bool,
    /// A fader, mute, and percentage while a microphone's mute or level changes.
    #[serde(default = "default_true")]
    pub microphone_level: bool,
    /// A slider whose icon toggles the keyboard light.
    #[serde(default = "default_true")]
    pub keyboard_light: bool,
    /// The new layout's short name for a few seconds after it changes.
    #[serde(default = "default_true")]
    pub keyboard_layout: bool,
    /// Low batteries and brief connections of accessories.
    #[serde(default = "default_true")]
    pub accessories: bool,
    /// The time left and stop control while a timed keep-awake session runs.
    #[serde(default = "default_true")]
    pub keep_awake: bool,
    /// The percentage at or below which an accessory reads as low.
    #[serde(default = "default_accessory_warning")]
    pub accessory_warning: u8,
    /// The percentage at or below which an accessory reads as critical.
    #[serde(default = "default_accessory_critical")]
    pub accessory_critical: u8,
}

fn default_accessory_warning() -> u8 {
    DEFAULT_ACCESSORY_WARNING_LEVEL
}

fn default_accessory_critical() -> u8 {
    DEFAULT_ACCESSORY_CRITICAL_LEVEL
}

impl Default for OverlayConfiguration {
    fn default() -> Self {
        Self {
            microphone: true,
            recording: true,
            alerts: true,
            volume: true,
            microphone_level: true,
            keyboard_light: true,
            keyboard_layout: true,
            accessories: true,
            keep_awake: true,
            accessory_warning: DEFAULT_ACCESSORY_WARNING_LEVEL,
            accessory_critical: DEFAULT_ACCESSORY_CRITICAL_LEVEL,
        }
    }
}

impl OverlayConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if !accessory_levels_valid(self.accessory_critical, self.accessory_warning) {
            return Err(ConfigurationError::InvalidAccessoryLevels {
                warning: self.accessory_warning,
                critical: self.accessory_critical,
            });
        }
        Ok(())
    }
}

/// Local diagnostic log detail and retention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoggingConfiguration {
    /// Adds debug detail to the warnings, errors, and lifecycle events.
    #[serde(default)]
    pub debug: bool,
    #[serde(default = "default_log_retention_days")]
    pub retention_days: u32,
    #[serde(default = "default_log_total_megabytes")]
    pub max_total_megabytes: u32,
}

fn default_log_retention_days() -> u32 {
    DEFAULT_LOG_RETENTION_DAYS
}
fn default_log_total_megabytes() -> u32 {
    DEFAULT_LOG_TOTAL_MEGABYTES
}

impl Default for LoggingConfiguration {
    fn default() -> Self {
        Self {
            debug: false,
            retention_days: DEFAULT_LOG_RETENTION_DAYS,
            max_total_megabytes: DEFAULT_LOG_TOTAL_MEGABYTES,
        }
    }
}

impl LoggingConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if !(MIN_LOG_RETENTION_DAYS..=MAX_LOG_RETENTION_DAYS).contains(&self.retention_days) {
            return Err(ConfigurationError::InvalidLogRetentionDays {
                days: self.retention_days,
            });
        }
        if !(MIN_LOG_TOTAL_MEGABYTES..=MAX_LOG_TOTAL_MEGABYTES).contains(&self.max_total_megabytes)
        {
            return Err(ConfigurationError::InvalidLogTotalMegabytes {
                megabytes: self.max_total_megabytes,
            });
        }
        Ok(())
    }
}

/// Refresh cadence and row bound for the process inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessConfiguration {
    #[serde(default = "default_process_refresh_millis")]
    pub refresh_millis: u32,
    #[serde(default = "default_process_rows")]
    pub max_rows: u32,
}

fn default_process_refresh_millis() -> u32 {
    DEFAULT_PROCESS_REFRESH_MILLIS
}

fn default_process_rows() -> u32 {
    DEFAULT_PROCESS_ROWS
}

impl Default for ProcessConfiguration {
    fn default() -> Self {
        Self {
            refresh_millis: DEFAULT_PROCESS_REFRESH_MILLIS,
            max_rows: DEFAULT_PROCESS_ROWS,
        }
    }
}

impl ProcessConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if !(MIN_PROCESS_REFRESH_MILLIS..=MAX_PROCESS_REFRESH_MILLIS).contains(&self.refresh_millis)
        {
            return Err(ConfigurationError::InvalidProcessRefreshMillis {
                millis: self.refresh_millis,
            });
        }
        if !(MIN_PROCESS_ROWS..=MAX_PROCESS_ROWS).contains(&self.max_rows) {
            return Err(ConfigurationError::InvalidProcessRows {
                rows: self.max_rows,
            });
        }
        Ok(())
    }
}

/// Defaults for the next screen recording.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingConfiguration {
    #[serde(default = "default_recording_framerate")]
    pub framerate: u32,
    /// Draw the pointer into the recording when the desktop can.
    #[serde(default = "default_true")]
    pub cursor: bool,
    #[serde(default)]
    pub system_audio: bool,
    /// Application whose playback the System track records; the whole output
    /// when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_audio_app: Option<String>,
    #[serde(default)]
    pub microphone: bool,
}

fn default_recording_framerate() -> u32 {
    DEFAULT_RECORDING_FRAMERATE
}

impl Default for RecordingConfiguration {
    fn default() -> Self {
        Self {
            framerate: DEFAULT_RECORDING_FRAMERATE,
            cursor: true,
            system_audio: false,
            system_audio_app: None,
            microphone: false,
        }
    }
}

impl RecordingConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if !(MIN_RECORDING_FRAMERATE..=MAX_RECORDING_FRAMERATE).contains(&self.framerate) {
            return Err(ConfigurationError::InvalidRecordingFramerate {
                framerate: self.framerate,
            });
        }
        if let Some(identity) = &self.system_audio_app {
            if !valid_audio_identity_list(std::slice::from_ref(identity), 1) {
                return Err(ConfigurationError::InvalidAudioList {
                    field: "recording.system_audio_app",
                });
            }
        }
        Ok(())
    }
}

/// OCR language and time limit for reading text from the screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenToolsConfiguration {
    /// Tesseract language codes, such as `eng` or `eng+deu`.
    #[serde(default = "default_ocr_language")]
    pub ocr_language: String,
    #[serde(default = "default_ocr_timeout_seconds")]
    pub ocr_timeout_seconds: u32,
}

fn default_ocr_language() -> String {
    DEFAULT_OCR_LANGUAGE.to_owned()
}

fn default_ocr_timeout_seconds() -> u32 {
    DEFAULT_OCR_TIMEOUT_SECONDS
}

impl Default for ScreenToolsConfiguration {
    fn default() -> Self {
        Self {
            ocr_language: default_ocr_language(),
            ocr_timeout_seconds: DEFAULT_OCR_TIMEOUT_SECONDS,
        }
    }
}

impl ScreenToolsConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if !valid_ocr_language(&self.ocr_language) {
            return Err(ConfigurationError::InvalidOcrLanguage {
                language: self.ocr_language.clone(),
            });
        }
        if !(MIN_OCR_TIMEOUT_SECONDS..=MAX_OCR_TIMEOUT_SECONDS).contains(&self.ocr_timeout_seconds)
        {
            return Err(ConfigurationError::InvalidOcrTimeoutSeconds {
                seconds: self.ocr_timeout_seconds,
            });
        }
        Ok(())
    }
}

/// Tesseract language codes: 1–64 bytes of ASCII letters, digits, `_`, and `+`.
pub fn valid_ocr_language(language: &str) -> bool {
    (1..=64).contains(&language.len())
        && language
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'+')
}

/// Modifier keys of a global shortcut trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShortcutModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
}

/// A key combination in the freedesktop shortcuts format, e.g. `LOGO+ALT+m`.
///
/// At least one modifier is required, so a global grab never swallows a plain key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutTrigger {
    pub modifiers: ShortcutModifiers,
    /// An XKB keysym name such as `m`, `F12`, or `space`.
    pub key: String,
}

impl ShortcutTrigger {
    pub fn parse(text: &str) -> Result<Self, ConfigurationError> {
        let invalid = || ConfigurationError::InvalidShortcutTrigger {
            trigger: text.to_owned(),
        };
        let mut parts = text.split('+').map(str::trim).collect::<Vec<_>>();
        let key = parts
            .pop()
            .filter(|key| !key.is_empty())
            .ok_or_else(invalid)?;
        if !key
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
        {
            return Err(invalid());
        }
        let mut modifiers = ShortcutModifiers::default();
        for part in parts {
            let flag = match part.to_ascii_uppercase().as_str() {
                "CTRL" | "CONTROL" => &mut modifiers.ctrl,
                "ALT" => &mut modifiers.alt,
                "SHIFT" => &mut modifiers.shift,
                "LOGO" | "SUPER" => &mut modifiers.logo,
                _ => return Err(invalid()),
            };
            if *flag {
                return Err(invalid());
            }
            *flag = true;
        }
        if modifiers == ShortcutModifiers::default() {
            return Err(invalid());
        }
        Ok(Self {
            modifiers,
            key: key.to_owned(),
        })
    }
}

impl ShortcutTrigger {
    /// The desktop's own switcher key this trigger would take, when it is one.
    ///
    /// Kestrel never claims Alt+Tab or Super+Tab (with or without Shift for
    /// reverse cycling), because the desktop's switcher keeps them.
    pub fn desktop_switcher_shortcut(&self) -> Option<&'static str> {
        if self.modifiers.ctrl || !self.key.eq_ignore_ascii_case("tab") {
            return None;
        }
        match (self.modifiers.alt, self.modifiers.logo) {
            (true, false) => Some("Alt+Tab"),
            (false, true) => Some("Super+Tab"),
            _ => None,
        }
    }
}

impl fmt::Display for ShortcutTrigger {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (enabled, name) in [
            (self.modifiers.ctrl, "CTRL"),
            (self.modifiers.alt, "ALT"),
            (self.modifiers.shift, "SHIFT"),
            (self.modifiers.logo, "LOGO"),
        ] {
            if enabled {
                write!(formatter, "{name}+")?;
            }
        }
        formatter.write_str(&self.key)
    }
}

/// One global shortcut: a stable command ID and its preferred trigger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutBinding {
    pub command: String,
    pub trigger: String,
}

impl ShortcutBinding {
    fn new(command: &str, trigger: &str) -> Self {
        Self {
            command: command.to_owned(),
            trigger: trigger.to_owned(),
        }
    }

    /// Validates the command ID shape and the trigger; the command's meaning is
    /// checked by the application, which owns the command list.
    pub fn validate(&self) -> Result<ShortcutTrigger, ConfigurationError> {
        let shaped = !self.command.is_empty()
            && self.command.len() <= MAX_SHORTCUT_COMMAND_CHARS
            && self.command.chars().all(|character| {
                character.is_ascii_lowercase()
                    || character.is_ascii_digit()
                    || matches!(character, '.' | '-' | '_')
            });
        if !shaped {
            return Err(ConfigurationError::InvalidShortcutCommand {
                command: self.command.clone(),
            });
        }
        let trigger = ShortcutTrigger::parse(&self.trigger)?;
        if trigger.desktop_switcher_shortcut().is_some() {
            return Err(ConfigurationError::ReservedShortcutTrigger {
                trigger: self.trigger.clone(),
            });
        }
        Ok(trigger)
    }
}

/// Global-shortcut bindings registered while `global.shortcuts` runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutConfiguration {
    #[serde(default = "default_shortcut_bindings")]
    pub bindings: Vec<ShortcutBinding>,
}

fn default_shortcut_bindings() -> Vec<ShortcutBinding> {
    vec![
        ShortcutBinding::new("window.show", "LOGO+ALT+k"),
        ShortcutBinding::new("microphone.toggle-mute", "LOGO+ALT+m"),
        ShortcutBinding::new("audio.output-next", "LOGO+ALT+o"),
    ]
}

impl Default for ShortcutConfiguration {
    fn default() -> Self {
        Self {
            bindings: default_shortcut_bindings(),
        }
    }
}

impl ShortcutConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if self.bindings.len() > MAX_SHORTCUT_BINDINGS {
            return Err(ConfigurationError::TooManyShortcutBindings {
                bindings: self.bindings.len(),
            });
        }
        let mut commands = BTreeSet::new();
        let mut triggers = BTreeSet::new();
        for binding in &self.bindings {
            let trigger = binding.validate()?;
            if !commands.insert(binding.command.as_str()) {
                return Err(ConfigurationError::DuplicateShortcutCommand {
                    command: binding.command.clone(),
                });
            }
            if !triggers.insert(trigger.to_string().to_ascii_lowercase()) {
                return Err(ConfigurationError::DuplicateShortcutTrigger {
                    trigger: binding.trigger.clone(),
                });
            }
        }
        Ok(())
    }

    /// Sets `command`'s trigger, adding the binding at the end if it is new,
    /// or removes it for `None`. Other bindings keep their place.
    pub fn set_binding(
        &mut self,
        command: &str,
        trigger: Option<&ShortcutTrigger>,
    ) -> Result<(), ShortcutEditError> {
        let existing = self
            .bindings
            .iter()
            .position(|binding| binding.command == command);
        let Some(trigger) = trigger else {
            if let Some(index) = existing {
                self.bindings.remove(index);
            }
            return Ok(());
        };
        if let Some(desktop_shortcut) = trigger.desktop_switcher_shortcut() {
            return Err(ShortcutEditError::Reserved { desktop_shortcut });
        }
        let wanted = trigger.to_string().to_ascii_lowercase();
        if let Some(holder) = self.bindings.iter().find(|binding| {
            binding.command != command
                && ShortcutTrigger::parse(&binding.trigger)
                    .is_ok_and(|held| held.to_string().to_ascii_lowercase() == wanted)
        }) {
            return Err(ShortcutEditError::InUse {
                command: holder.command.clone(),
            });
        }
        match existing {
            Some(index) => self.bindings[index].trigger = trigger.to_string(),
            None if self.bindings.len() >= MAX_SHORTCUT_BINDINGS => {
                return Err(ShortcutEditError::Full);
            }
            None => self
                .bindings
                .push(ShortcutBinding::new(command, &trigger.to_string())),
        }
        Ok(())
    }
}

/// Why [`ShortcutConfiguration::set_binding`] refused an edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutEditError {
    /// Another command already uses the trigger.
    InUse { command: String },
    /// The desktop's own switcher keeps this combination.
    Reserved { desktop_shortcut: &'static str },
    /// The configuration already holds [`MAX_SHORTCUT_BINDINGS`] bindings.
    Full,
}

/// User intent for the bounded, memory-only clipboard history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardConfiguration {
    #[serde(default = "default_clipboard_max_items")]
    pub max_items: u32,
    #[serde(default = "default_clipboard_item_bytes")]
    pub max_item_bytes: u32,
    #[serde(default = "default_clipboard_image_bytes")]
    pub max_image_bytes: u32,
    #[serde(default = "default_clipboard_file_entries")]
    pub max_file_entries: u32,
    #[serde(default = "default_clipboard_total_bytes")]
    pub max_total_bytes: u32,
    #[serde(default = "default_clipboard_age_hours")]
    pub max_age_hours: u32,
    /// Seconds until the live selection is cleared; `0` disables. Saved entries are kept.
    #[serde(default)]
    pub clear_seconds: u64,
    #[serde(default)]
    pub filter_sensitive: bool,
    #[serde(default = "default_true")]
    pub paste_plain_text: bool,
    #[serde(default)]
    pub history_layout: ClipboardLayout,
    /// The keystroke sent to paste an entry into the previous application.
    #[serde(default)]
    pub paste_keys: ClipboardPasteKeys,
    /// Per-application paste shortcuts; `type_text` is not allowed here.
    #[serde(default)]
    pub paste_key_overrides: Vec<PasteKeyOverride>,
    /// Keeps pinned text entries in an encrypted store across restarts.
    #[serde(default)]
    pub keep_pinned: bool,
    /// How long a saved pin is kept, in days.
    #[serde(default = "default_clipboard_pinned_max_age_days")]
    pub pinned_max_age_days: u32,
}

/// How a history entry's paste operation reaches the previous application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardPasteKeys {
    #[default]
    CtrlV,
    CtrlShiftV,
    ShiftInsert,
    TypeText,
}

impl ClipboardPasteKeys {
    pub const ALL: [ClipboardPasteKeys; 4] = [
        ClipboardPasteKeys::CtrlV,
        ClipboardPasteKeys::CtrlShiftV,
        ClipboardPasteKeys::ShiftInsert,
        ClipboardPasteKeys::TypeText,
    ];

    /// The configured spelling of this method.
    pub const fn configuration_name(self) -> &'static str {
        match self {
            Self::CtrlV => "ctrl_v",
            Self::CtrlShiftV => "ctrl_shift_v",
            Self::ShiftInsert => "shift_insert",
            Self::TypeText => "type_text",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::CtrlV => "Ctrl+V",
            Self::CtrlShiftV => "Ctrl+Shift+V",
            Self::ShiftInsert => "Shift+Insert",
            Self::TypeText => "Type the text",
        }
    }

    /// Why the method is a sensible choice.
    pub const fn description(self) -> &'static str {
        match self {
            Self::CtrlV => "Most applications paste with Ctrl+V.",
            Self::CtrlShiftV => "Terminals and some editors paste with Ctrl+Shift+V.",
            Self::ShiftInsert => "Terminals and legacy applications paste with Shift+Insert.",
            Self::TypeText => {
                "Types the entry into the app instead of sending a paste shortcut. Use it when \
                 the paste shortcut arrives as a plain letter. Text only; multi-line text is \
                 typed line by line, so each line runs in a terminal."
            }
        }
    }
}

/// One application's own paste shortcut.
///
/// `type_text` is deliberately allowed in storage for reuse of the shortcut
/// type; the configuration reader rejects it per application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasteKeyOverride {
    pub app_id: String,
    pub keys: ClipboardPasteKeys,
}

/// How the clipboard history panel lays out entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardLayout {
    /// A resizable list with room for previews.
    #[default]
    List,
    /// A horizontal row of cards.
    Cards,
}

impl ClipboardLayout {
    pub const ALL: [ClipboardLayout; 2] = [ClipboardLayout::List, ClipboardLayout::Cards];

    pub const fn label(self) -> &'static str {
        match self {
            Self::List => "List",
            Self::Cards => "Cards",
        }
    }
}

fn default_clipboard_max_items() -> u32 {
    DEFAULT_CLIPBOARD_MAX_ITEMS
}

fn default_clipboard_item_bytes() -> u32 {
    DEFAULT_CLIPBOARD_ITEM_BYTES
}

fn default_clipboard_image_bytes() -> u32 {
    DEFAULT_CLIPBOARD_IMAGE_BYTES
}

fn default_clipboard_file_entries() -> u32 {
    DEFAULT_CLIPBOARD_FILE_ENTRIES
}

fn default_clipboard_total_bytes() -> u32 {
    DEFAULT_CLIPBOARD_TOTAL_BYTES
}

fn default_clipboard_age_hours() -> u32 {
    DEFAULT_CLIPBOARD_AGE_HOURS
}

fn default_clipboard_pinned_max_age_days() -> u32 {
    DEFAULT_CLIPBOARD_PINNED_MAX_AGE_DAYS
}

fn default_true() -> bool {
    true
}

impl Default for ClipboardConfiguration {
    fn default() -> Self {
        Self {
            max_items: DEFAULT_CLIPBOARD_MAX_ITEMS,
            max_item_bytes: DEFAULT_CLIPBOARD_ITEM_BYTES,
            max_image_bytes: DEFAULT_CLIPBOARD_IMAGE_BYTES,
            max_file_entries: DEFAULT_CLIPBOARD_FILE_ENTRIES,
            max_total_bytes: DEFAULT_CLIPBOARD_TOTAL_BYTES,
            max_age_hours: DEFAULT_CLIPBOARD_AGE_HOURS,
            clear_seconds: 0,
            filter_sensitive: false,
            paste_plain_text: true,
            history_layout: ClipboardLayout::List,
            paste_keys: ClipboardPasteKeys::CtrlV,
            paste_key_overrides: Vec::new(),
            keep_pinned: false,
            pinned_max_age_days: DEFAULT_CLIPBOARD_PINNED_MAX_AGE_DAYS,
        }
    }
}

impl ClipboardConfiguration {
    /// Validates every retention bound and the automatic clear interval.
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if !(1..=MAX_CLIPBOARD_MAX_ITEMS).contains(&self.max_items) {
            return Err(ConfigurationError::InvalidClipboardMaxItems {
                items: self.max_items,
            });
        }
        if !(MIN_CLIPBOARD_ITEM_BYTES..=MAX_CLIPBOARD_ITEM_BYTES).contains(&self.max_item_bytes) {
            return Err(ConfigurationError::InvalidClipboardItemBytes {
                bytes: self.max_item_bytes,
            });
        }
        if !(MIN_CLIPBOARD_ITEM_BYTES..=MAX_CLIPBOARD_IMAGE_BYTES).contains(&self.max_image_bytes) {
            return Err(ConfigurationError::InvalidClipboardImageBytes {
                bytes: self.max_image_bytes,
            });
        }
        if !(1..=MAX_CLIPBOARD_FILE_ENTRIES).contains(&self.max_file_entries) {
            return Err(ConfigurationError::InvalidClipboardFileEntries {
                entries: self.max_file_entries,
            });
        }
        if !(MIN_CLIPBOARD_ITEM_BYTES..=MAX_CLIPBOARD_TOTAL_BYTES).contains(&self.max_total_bytes) {
            return Err(ConfigurationError::InvalidClipboardTotalBytes {
                bytes: self.max_total_bytes,
            });
        }
        if self.max_item_bytes > self.max_total_bytes || self.max_image_bytes > self.max_total_bytes
        {
            return Err(ConfigurationError::InvalidClipboardTotalBytes {
                bytes: self.max_total_bytes,
            });
        }
        if !(1..=MAX_CLIPBOARD_AGE_HOURS).contains(&self.max_age_hours) {
            return Err(ConfigurationError::InvalidClipboardAgeHours {
                hours: self.max_age_hours,
            });
        }
        if self.clear_seconds > MAX_CLIPBOARD_CLEAR_SECONDS {
            return Err(ConfigurationError::InvalidClipboardClearSeconds {
                seconds: self.clear_seconds,
            });
        }
        if !(MIN_CLIPBOARD_PINNED_MAX_AGE_DAYS..=MAX_CLIPBOARD_PINNED_MAX_AGE_DAYS)
            .contains(&self.pinned_max_age_days)
        {
            return Err(ConfigurationError::InvalidClipboardPinnedMaxAgeDays {
                days: self.pinned_max_age_days,
            });
        }
        Ok(())
    }
}

/// A variable a snippet may reference, rendered locally at insert time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SnippetVariable {
    Date,
    Time,
    DateTime,
    Timezone,
    UtcOffset,
    Clipboard,
}

impl SnippetVariable {
    pub const ALL: [SnippetVariable; 6] = [
        SnippetVariable::Date,
        SnippetVariable::Time,
        SnippetVariable::DateTime,
        SnippetVariable::Timezone,
        SnippetVariable::UtcOffset,
        SnippetVariable::Clipboard,
    ];

    pub const fn token(self) -> &'static str {
        match self {
            Self::Date => "{{date}}",
            Self::Time => "{{time}}",
            Self::DateTime => "{{datetime}}",
            Self::Timezone => "{{timezone}}",
            Self::UtcOffset => "{{utc_offset}}",
            Self::Clipboard => "{{clipboard}}",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Date => "Local date",
            Self::Time => "Local time",
            Self::DateTime => "Local date and time",
            Self::Timezone => "Local time zone",
            Self::UtcOffset => "Local UTC offset",
            Self::Clipboard => "Clipboard text",
        }
    }

    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|variable| variable.token() == token)
    }
}

/// A portable snippet definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub name: String,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub trigger: Option<String>,
    pub content: String,
}

impl Snippet {
    pub fn new(
        name: impl Into<String>,
        folder: Option<String>,
        trigger: Option<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            folder,
            trigger,
            content: content.into(),
        }
    }

    pub fn validate(&self, max_content_bytes: u32) -> Result<(), SnippetError> {
        let name = self.name.trim();
        if name.chars().count() < MIN_SNIPPET_NAME_CHARS {
            return Err(SnippetError::EmptyName);
        }
        if name.chars().count() > MAX_SNIPPET_NAME_CHARS {
            return Err(SnippetError::NameTooLong {
                name: self.name.clone(),
            });
        }
        if let Some(folder) = self.folder.as_deref().map(str::trim) {
            if folder.is_empty() {
                return Err(SnippetError::EmptyFolder);
            }
            if folder.chars().count() > MAX_SNIPPET_FOLDER_CHARS {
                return Err(SnippetError::FolderTooLong {
                    folder: folder.to_owned(),
                });
            }
        }
        if let Some(trigger) = self.trigger.as_deref().map(str::trim) {
            if trigger.is_empty() {
                return Err(SnippetError::EmptyTrigger);
            }
            if trigger.chars().count() > MAX_SNIPPET_TRIGGER_CHARS {
                return Err(SnippetError::TriggerTooLong {
                    trigger: trigger.to_owned(),
                });
            }
            if trigger.chars().any(char::is_whitespace) {
                return Err(SnippetError::TriggerContainsWhitespace {
                    trigger: trigger.to_owned(),
                });
            }
        }
        if self.content.len() > max_content_bytes as usize {
            return Err(SnippetError::ContentTooLong {
                bytes: self.content.len(),
                maximum: max_content_bytes,
            });
        }
        let mut variables = 0usize;
        for token in variable_tokens(&self.content) {
            match SnippetVariable::parse(token) {
                Some(_) => {
                    variables += 1;
                    if variables > MAX_SNIPPET_VARIABLES {
                        return Err(SnippetError::TooManyVariables {
                            maximum: MAX_SNIPPET_VARIABLES,
                        });
                    }
                }
                None => {
                    return Err(SnippetError::UnknownVariable {
                        token: token.to_owned(),
                    });
                }
            }
        }
        Ok(())
    }
}

/// Collects `{{...}}` tokens from snippet content.
pub fn variable_tokens(content: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut rest = content;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start..];
        let Some(end) = after.find("}}") else {
            break;
        };
        tokens.push(&after[..end + 2]);
        rest = &after[end + 2..];
    }
    tokens
}

/// A rejected snippet definition or library operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnippetError {
    EmptyName,
    NameTooLong { name: String },
    DuplicateName { name: String },
    EmptyFolder,
    FolderTooLong { folder: String },
    EmptyTrigger,
    TriggerTooLong { trigger: String },
    TriggerContainsWhitespace { trigger: String },
    DuplicateTrigger { trigger: String },
    TriggerNotDelimited { trigger: String },
    ContentTooLong { bytes: usize, maximum: u32 },
    TooManyVariables { maximum: usize },
    UnknownVariable { token: String },
    UnknownSnippet { name: String },
}

impl std::fmt::Display for SnippetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyName => formatter.write_str("a snippet needs a name"),
            Self::NameTooLong { name } => write!(
                formatter,
                "snippet name \"{name}\" is longer than {MAX_SNIPPET_NAME_CHARS} characters"
            ),
            Self::DuplicateName { name } => {
                write!(formatter, "Another snippet is already called {name}.")
            }
            Self::EmptyFolder => formatter.write_str("a snippet folder needs a name"),
            Self::FolderTooLong { folder } => write!(
                formatter,
                "folder \"{folder}\" is longer than {MAX_SNIPPET_FOLDER_CHARS} characters"
            ),
            Self::EmptyTrigger => formatter.write_str("a snippet trigger cannot be empty"),
            Self::TriggerTooLong { trigger } => write!(
                formatter,
                "trigger \"{trigger}\" is longer than {MAX_SNIPPET_TRIGGER_CHARS} characters"
            ),
            Self::TriggerContainsWhitespace { trigger } => write!(
                formatter,
                "trigger \"{trigger}\" must not contain whitespace"
            ),
            Self::DuplicateTrigger { trigger } => write!(
                formatter,
                "Another snippet already uses the trigger {trigger}."
            ),
            Self::TriggerNotDelimited { trigger: _ } => {
                formatter.write_str("A trigger must start with a symbol, such as ;addr.")
            }
            Self::ContentTooLong { bytes, maximum } => write!(
                formatter,
                "snippet content is {bytes} bytes, above the {maximum} byte bound"
            ),
            Self::TooManyVariables { maximum } => {
                write!(
                    formatter,
                    "a snippet may reference at most {maximum} variables"
                )
            }
            Self::UnknownVariable { token } => {
                write!(formatter, "\"{token}\" is not a supported variable")
            }
            Self::UnknownSnippet { name } => {
                write!(formatter, "no snippet named \"{name}\" is stored")
            }
        }
    }
}

impl std::error::Error for SnippetError {}

/// User intent for the snippet library and its insert path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetConfiguration {
    #[serde(default = "default_snippet_content_bytes")]
    pub max_content_bytes: u32,
    #[serde(default = "default_snippet_clipboard_bytes")]
    pub clipboard_variable_bytes: u32,
    #[serde(default = "default_snippet_insert_timeout_millis")]
    pub insert_timeout_millis: u64,
    #[serde(default)]
    pub preferred_provider: SnippetProviderPreference,
}

/// `Auto` selects input-device providers through an explicit preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SnippetProviderPreference {
    #[default]
    Auto,
    Wtype,
    Ydotool,
    Xdotool,
}

impl SnippetProviderPreference {
    pub const ALL: [SnippetProviderPreference; 4] = [
        SnippetProviderPreference::Auto,
        SnippetProviderPreference::Wtype,
        SnippetProviderPreference::Ydotool,
        SnippetProviderPreference::Xdotool,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic (no input-group access)",
            Self::Wtype => "wtype (Wayland virtual keyboard)",
            Self::Ydotool => "ydotool (uinput; requires input-device access)",
            Self::Xdotool => "xdotool (X11)",
        }
    }

    pub const fn executable(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Wtype => Some("wtype"),
            Self::Ydotool => Some("ydotool"),
            Self::Xdotool => Some("xdotool"),
        }
    }
}

fn default_snippet_content_bytes() -> u32 {
    DEFAULT_SNIPPET_CONTENT_BYTES
}

fn default_snippet_clipboard_bytes() -> u32 {
    DEFAULT_SNIPPET_CLIPBOARD_BYTES
}

fn default_snippet_insert_timeout_millis() -> u64 {
    DEFAULT_SNIPPET_INSERT_TIMEOUT_MILLIS
}

impl Default for SnippetConfiguration {
    fn default() -> Self {
        Self {
            max_content_bytes: DEFAULT_SNIPPET_CONTENT_BYTES,
            clipboard_variable_bytes: DEFAULT_SNIPPET_CLIPBOARD_BYTES,
            insert_timeout_millis: DEFAULT_SNIPPET_INSERT_TIMEOUT_MILLIS,
            preferred_provider: SnippetProviderPreference::default(),
        }
    }
}

impl SnippetConfiguration {
    pub fn validate(&self) -> Result<(), ConfigurationError> {
        if !(MIN_SNIPPET_CONTENT_BYTES..=MAX_SNIPPET_CONTENT_BYTES)
            .contains(&self.max_content_bytes)
        {
            return Err(ConfigurationError::InvalidSnippetContentBytes {
                bytes: self.max_content_bytes,
            });
        }
        if !(MIN_SNIPPET_CLIPBOARD_BYTES..=MAX_SNIPPET_CLIPBOARD_BYTES)
            .contains(&self.clipboard_variable_bytes)
        {
            return Err(ConfigurationError::InvalidSnippetClipboardBytes {
                bytes: self.clipboard_variable_bytes,
            });
        }
        if !(MIN_SNIPPET_INSERT_TIMEOUT_MILLIS..=MAX_SNIPPET_INSERT_TIMEOUT_MILLIS)
            .contains(&self.insert_timeout_millis)
        {
            return Err(ConfigurationError::InvalidSnippetInsertTimeout {
                millis: self.insert_timeout_millis,
            });
        }
        Ok(())
    }
}

/// An invalid portable configuration contract.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigurationError {
    UnsupportedSchemaVersion { version: u32 },
    InvalidFeatureId { feature_id: String },
    InvalidMonitorRefreshInterval { millis: u64 },
    InvalidMonitorHistorySamples { samples: u32 },
    DuplicateMonitorReadout,
    InvalidTrayReadouts,
    InvalidAlertThreshold { kind: AlertKind, threshold: f64 },
    InvalidAlertSustainSamples { kind: AlertKind, samples: u32 },
    InvalidAlertCooldown { kind: AlertKind, seconds: u64 },
    InvalidAudioBoostPercent { percent: u8 },
    InvalidAudioDisconnectVolumePercent { percent: u8 },
    InvalidAudioList { field: &'static str },
    InvalidSpeedTestDownloadMegabytes { megabytes: u32 },
    InvalidSpeedTestUploadMegabytes { megabytes: u32 },
    InvalidSpeedTestTimeoutSeconds { seconds: u32 },
    InvalidCaptureMaxEntries { entries: u32 },
    InvalidCaptureTotalMegabytes { megabytes: u32 },
    InvalidCaptureAgeHours { hours: u32 },
    InvalidProcessRefreshMillis { millis: u32 },
    InvalidProcessRows { rows: u32 },
    InvalidOcrLanguage { language: String },
    InvalidOcrTimeoutSeconds { seconds: u32 },
    InvalidRecordingFramerate { framerate: u32 },
    TooManyShortcutBindings { bindings: usize },
    InvalidShortcutCommand { command: String },
    InvalidShortcutTrigger { trigger: String },
    ReservedShortcutTrigger { trigger: String },
    DuplicateShortcutCommand { command: String },
    DuplicateShortcutTrigger { trigger: String },
    InvalidClipboardMaxItems { items: u32 },
    InvalidClipboardItemBytes { bytes: u32 },
    InvalidClipboardImageBytes { bytes: u32 },
    InvalidClipboardFileEntries { entries: u32 },
    InvalidClipboardTotalBytes { bytes: u32 },
    InvalidClipboardAgeHours { hours: u32 },
    InvalidClipboardClearSeconds { seconds: u64 },
    InvalidClipboardPinnedMaxAgeDays { days: u32 },
    InvalidSnippetContentBytes { bytes: u32 },
    InvalidSnippetClipboardBytes { bytes: u32 },
    InvalidSnippetInsertTimeout { millis: u64 },
    InvalidScratchpadMaxNotes { notes: u32 },
    InvalidScratchpadNoteBytes { bytes: u32 },
    InvalidScratchpadAgeDays { days: u32 },
    InvalidShelfMaxItems { items: u32 },
    InvalidShelfTextBytes { bytes: u32 },
    InvalidShelfImageBytes { bytes: u32 },
    InvalidShelfAgeHours { hours: u32 },
    InvalidLogRetentionDays { days: u32 },
    InvalidLogTotalMegabytes { megabytes: u32 },
    InvalidCommandResults { results: u32 },
    MissingCommandFileRoot,
    TooManyCommandFileRoots { roots: usize },
    InvalidCommandFileRoot { root: String },
    DuplicateCommandFileRoot { root: String },
    TooManyCommandScripts { scripts: usize },
    InvalidCommandScriptName { name: String },
    DuplicateCommandScriptName { name: String },
    InvalidCommandScriptExecutable { executable: String },
    InvalidCommandScriptArgs { name: String },
    InvalidCommandScriptTimeout { name: String, millis: u64 },
    InvalidCommandScriptOutput { name: String, bytes: u32 },
    TooManyQuickPanelFavorites { favorites: usize },
    InvalidQuickPanelFavorite { favorite: String },
    DuplicateQuickPanelFavorite { favorite: String },
    InvalidAccessoryLevels { warning: u8, critical: u8 },
}

// Validation rejects non-finite thresholds.
impl Eq for ConfigurationError {}

/// Validates a stable namespaced identifier independently of UI and platform.
pub fn validate_feature_id(feature_id: &str) -> Result<(), ConfigurationError> {
    let valid = !feature_id.is_empty()
        && feature_id.split('.').all(|segment| {
            !segment.is_empty()
                && segment.chars().all(|character| {
                    character.is_ascii_alphanumeric() || character == '_' || character == '-'
                })
        });

    if valid {
        Ok(())
    } else {
        Err(ConfigurationError::InvalidFeatureId {
            feature_id: feature_id.to_owned(),
        })
    }
}

/// A structured, UI-agnostic explanation of a feature's current availability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityReport {
    pub feature_id: &'static str,
    pub status: CapabilityStatus,
    pub summary: String,
    pub selected_backend: Option<String>,
    pub alternatives_considered: Vec<String>,
    pub remediation: Option<String>,
    pub evidence: Vec<CapabilityEvidence>,
}

impl CapabilityReport {
    pub fn new(
        feature_id: &'static str,
        status: CapabilityStatus,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            feature_id,
            status,
            summary: summary.into(),
            selected_backend: None,
            alternatives_considered: Vec::new(),
            remediation: None,
            evidence: Vec::new(),
        }
    }

    pub fn with_selected_backend(mut self, backend: impl Into<String>) -> Self {
        self.selected_backend = Some(backend.into());
        self
    }

    pub fn with_remediation(mut self, remediation: impl Into<String>) -> Self {
        self.remediation = Some(remediation.into());
        self
    }

    pub fn with_alternative(mut self, alternative: impl Into<String>) -> Self {
        self.alternatives_considered.push(alternative.into());
        self
    }

    pub fn with_evidence(mut self, evidence: CapabilityEvidence) -> Self {
        self.evidence.push(evidence);
        self
    }
}

/// Metadata that every independently enabled Kestrel feature must provide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub capability: CapabilityStatus,
    pub configurable: bool,
    pub cost: ResourceCost,
}

impl FeatureSpec {
    pub fn new(id: &'static str, label: &'static str, capability: CapabilityStatus) -> Self {
        Self {
            id,
            label,
            capability,
            configurable: true,
            cost: ResourceCost::default(),
        }
    }

    pub fn with_configurable(mut self, configurable: bool) -> Self {
        self.configurable = configurable;
        self
    }

    pub fn with_cost(mut self, cost: ResourceCost) -> Self {
        self.cost = cost;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AlertKind, ApplicationConfiguration, AudioDisconnectPolicy, AudioOutputSwitch,
        CURRENT_CONFIGURATION_SCHEMA_VERSION, ClipboardConfiguration, ConfigurationError,
        DEFAULT_AUDIO_BOOST_PERCENT, DEFAULT_AUDIO_DISCONNECT_VOLUME_PERCENT,
        DEFAULT_CLIPBOARD_AGE_HOURS, DEFAULT_CLIPBOARD_FILE_ENTRIES, DEFAULT_CLIPBOARD_IMAGE_BYTES,
        DEFAULT_CLIPBOARD_ITEM_BYTES, DEFAULT_CLIPBOARD_MAX_ITEMS,
        DEFAULT_CLIPBOARD_PINNED_MAX_AGE_DAYS, DEFAULT_CLIPBOARD_TOTAL_BYTES,
        MAX_ALERT_COOLDOWN_SECONDS, MAX_ALERT_SUSTAIN_SAMPLES, MAX_ALERT_THRESHOLD_PERCENT,
        MAX_AUDIO_BOOST_PERCENT, MAX_CLIPBOARD_AGE_HOURS, MAX_CLIPBOARD_CLEAR_SECONDS,
        MAX_CLIPBOARD_FILE_ENTRIES, MAX_CLIPBOARD_IMAGE_BYTES, MAX_CLIPBOARD_MAX_ITEMS,
        MAX_CLIPBOARD_PINNED_MAX_AGE_DAYS, MAX_MONITOR_HISTORY_SAMPLES,
        MAX_MONITOR_REFRESH_INTERVAL_MILLIS, MAX_SNIPPET_CONTENT_BYTES,
        MAX_SNIPPET_INSERT_TIMEOUT_MILLIS, MAX_SNIPPET_NAME_CHARS, MAX_SNIPPET_VARIABLES,
        MAX_TEMPERATURE_ALERT_THRESHOLD_CELSIUS, MIN_ALERT_SUSTAIN_SAMPLES,
        MIN_CLIPBOARD_ITEM_BYTES, MIN_CLIPBOARD_PINNED_MAX_AGE_DAYS,
        MIN_MONITOR_REFRESH_INTERVAL_MILLIS, MIN_SNIPPET_CLIPBOARD_BYTES, MonitorReadout, Snippet,
        SnippetConfiguration, SnippetError, SnippetProviderPreference, SnippetVariable,
        UNAMPLIFIED_AUDIO_VOLUME_PERCENT, variable_tokens,
    };

    #[test]
    fn byte_sizes_switch_at_the_rounded_boundary() {
        for (value, expected) in [
            (super::format_bytes(512.0), "512 B"),
            (super::format_bytes(1023.6), "1.0 KiB"),
            (super::format_bytes(1023.97 * 1024.0), "1.0 MiB"),
            (super::format_bytes(1000.0 * 1024.0), "1000.0 KiB"),
        ] {
            assert_eq!(value, expected);
        }
    }

    #[test]
    fn configuration_tracks_enablement_by_stable_feature_id() {
        let mut configuration = ApplicationConfiguration::default();

        configuration
            .set_feature_enabled("audio.mixer", true)
            .expect("valid feature ID");

        assert!(configuration.feature_enabled("audio.mixer"));
        assert!(!configuration.feature_enabled("clipboard.history"));
        assert_eq!(
            configuration.schema_version,
            CURRENT_CONFIGURATION_SCHEMA_VERSION
        );
    }

    #[test]
    fn configuration_rejects_malformed_feature_ids() {
        let mut configuration = ApplicationConfiguration::default();

        let error = configuration
            .set_feature_enabled("not a feature", true)
            .expect_err("spaces are not valid in stable feature IDs");

        assert_eq!(
            error,
            ConfigurationError::InvalidFeatureId {
                feature_id: "not a feature".to_string(),
            }
        );
    }

    #[test]
    fn feature_snapshot_restores_absence_and_values_exactly() {
        let mut configuration = ApplicationConfiguration::default();
        configuration
            .set_feature_enabled("audio.mixer", true)
            .expect("valid feature ID");
        let snapshot = configuration.snapshot_features();
        configuration.features.clear();
        configuration
            .set_feature_enabled("clipboard.history", false)
            .expect("valid feature ID");
        configuration.restore_feature_snapshot(snapshot);
        assert!(configuration.feature_enabled("audio.mixer"));
        assert!(!configuration.features.contains_key("clipboard.history"));
    }

    #[test]
    fn default_configuration_validates() {
        let configuration = ApplicationConfiguration::default();

        assert_eq!(configuration.validate(), Ok(()));
        assert_eq!(
            configuration.monitoring.readouts,
            MonitorReadout::ALL.to_vec()
        );
    }

    #[test]
    fn configuration_validation_accepts_boundaries_and_rejects_outside() {
        #[derive(Clone, Copy)]
        enum Case {
            Refresh(u64),
            History(u32),
            Boost(u8),
            Disconnect(u8),
        }

        let cases = [
            (
                "refresh minimum",
                Case::Refresh(MIN_MONITOR_REFRESH_INTERVAL_MILLIS),
            ),
            (
                "refresh maximum",
                Case::Refresh(MAX_MONITOR_REFRESH_INTERVAL_MILLIS),
            ),
            (
                "refresh below minimum",
                Case::Refresh(MIN_MONITOR_REFRESH_INTERVAL_MILLIS - 1),
            ),
            (
                "refresh above maximum",
                Case::Refresh(MAX_MONITOR_REFRESH_INTERVAL_MILLIS + 1),
            ),
            ("history minimum", Case::History(1)),
            (
                "history maximum",
                Case::History(MAX_MONITOR_HISTORY_SAMPLES),
            ),
            ("history below minimum", Case::History(0)),
            (
                "history above maximum",
                Case::History(MAX_MONITOR_HISTORY_SAMPLES + 1),
            ),
            (
                "boost minimum",
                Case::Boost(UNAMPLIFIED_AUDIO_VOLUME_PERCENT),
            ),
            ("boost maximum", Case::Boost(MAX_AUDIO_BOOST_PERCENT)),
            (
                "boost below minimum",
                Case::Boost(UNAMPLIFIED_AUDIO_VOLUME_PERCENT - 1),
            ),
            (
                "boost above maximum",
                Case::Boost(MAX_AUDIO_BOOST_PERCENT + 1),
            ),
            ("disconnect minimum", Case::Disconnect(0)),
            (
                "disconnect maximum",
                Case::Disconnect(UNAMPLIFIED_AUDIO_VOLUME_PERCENT),
            ),
            (
                "disconnect above maximum",
                Case::Disconnect(UNAMPLIFIED_AUDIO_VOLUME_PERCENT + 1),
            ),
        ];

        for (case, input) in cases {
            let mut configuration = ApplicationConfiguration::default();
            match input {
                Case::Refresh(millis) => configuration.monitoring.refresh_interval_millis = millis,
                Case::History(samples) => configuration.monitoring.history_samples = samples,
                Case::Boost(percent) => configuration.audio.boost_percent = percent,
                Case::Disconnect(percent) => {
                    configuration.audio.disconnect_volume_percent = percent
                }
            }
            let expected = match input {
                Case::Refresh(millis)
                    if (MIN_MONITOR_REFRESH_INTERVAL_MILLIS
                        ..=MAX_MONITOR_REFRESH_INTERVAL_MILLIS)
                        .contains(&millis) =>
                {
                    Ok(())
                }
                Case::Refresh(millis) => {
                    Err(ConfigurationError::InvalidMonitorRefreshInterval { millis })
                }
                Case::History(samples) if (1..=MAX_MONITOR_HISTORY_SAMPLES).contains(&samples) => {
                    Ok(())
                }
                Case::History(samples) => {
                    Err(ConfigurationError::InvalidMonitorHistorySamples { samples })
                }
                Case::Boost(percent)
                    if (UNAMPLIFIED_AUDIO_VOLUME_PERCENT..=MAX_AUDIO_BOOST_PERCENT)
                        .contains(&percent) =>
                {
                    Ok(())
                }
                Case::Boost(percent) => {
                    Err(ConfigurationError::InvalidAudioBoostPercent { percent })
                }
                Case::Disconnect(percent) if percent <= UNAMPLIFIED_AUDIO_VOLUME_PERCENT => Ok(()),
                Case::Disconnect(percent) => {
                    Err(ConfigurationError::InvalidAudioDisconnectVolumePercent { percent })
                }
            };
            assert_eq!(configuration.validate(), expected, "{case}");
        }
    }

    #[test]
    fn tray_readouts_are_bounded_and_unique() {
        let mut configuration = ApplicationConfiguration::default();
        configuration.monitoring.tray_readouts = vec![
            MonitorReadout::Cpu,
            MonitorReadout::Memory,
            MonitorReadout::Gpu,
        ];
        assert_eq!(configuration.validate(), Ok(()));
        configuration
            .monitoring
            .tray_readouts
            .push(MonitorReadout::Disk);
        assert_eq!(
            configuration.validate(),
            Err(ConfigurationError::InvalidTrayReadouts)
        );
        configuration.monitoring.tray_readouts = vec![MonitorReadout::Cpu, MonitorReadout::Cpu];
        assert_eq!(
            configuration.validate(),
            Err(ConfigurationError::InvalidTrayReadouts)
        );
    }

    #[test]
    fn audio_identity_lists_reject_duplicates_blanks_controls_and_overflow() {
        use crate::{
            MAX_AUDIO_IDENTITY_BYTES, MAX_AUDIO_PRIORITY_DEVICES, MAX_MIXER_EXCLUSIONS,
            MAX_MIXER_FAVORITES,
        };
        let names = |count: usize| -> Vec<String> {
            (0..count).map(|index| format!("device-{index}")).collect()
        };
        let mut configuration = ApplicationConfiguration::default();
        configuration.audio.output_priority = names(MAX_AUDIO_PRIORITY_DEVICES);
        configuration.audio.mixer_favorites = names(MAX_MIXER_FAVORITES);
        configuration.audio.excluded_apps = names(MAX_MIXER_EXCLUSIONS);
        assert_eq!(configuration.validate(), Ok(()));

        for (field, list) in [
            ("output_priority", names(MAX_AUDIO_PRIORITY_DEVICES + 1)),
            ("output_priority", vec!["a".to_owned(), "a".to_owned()]),
            ("output_priority", vec![String::new()]),
            ("output_priority", vec!["a\nb".to_owned()]),
            (
                "output_priority",
                vec!["x".repeat(MAX_AUDIO_IDENTITY_BYTES + 1)],
            ),
            ("excluded_apps", names(MAX_MIXER_EXCLUSIONS + 1)),
            ("excluded_apps", vec!["a".to_owned(), "a".to_owned()]),
            ("excluded_apps", vec![String::new()]),
            ("excluded_apps", vec!["a\nb".to_owned()]),
            (
                "excluded_apps",
                vec!["x".repeat(MAX_AUDIO_IDENTITY_BYTES + 1)],
            ),
        ] {
            let mut configuration = ApplicationConfiguration::default();
            match field {
                "output_priority" => configuration.audio.output_priority = list,
                "excluded_apps" => configuration.audio.excluded_apps = list,
                _ => unreachable!("the test covers output_priority and excluded_apps"),
            }
            assert_eq!(
                configuration.validate(),
                Err(ConfigurationError::InvalidAudioList { field })
            );
        }
    }

    #[test]
    fn audio_defaults_keep_boost_bounded_and_disconnect_policy_conservative() {
        let audio = ApplicationConfiguration::default().audio;

        assert_eq!(audio.boost_percent, DEFAULT_AUDIO_BOOST_PERCENT);
        assert!(audio.boost_percent < MAX_AUDIO_BOOST_PERCENT);
        assert!(audio.boost_percent > UNAMPLIFIED_AUDIO_VOLUME_PERCENT);
        assert_eq!(audio.output_switch, AudioOutputSwitch::DefaultOutput);
        assert_eq!(
            audio.disconnect_policy,
            AudioDisconnectPolicy::PreserveVolume
        );
        assert_eq!(
            audio.disconnect_volume_percent,
            DEFAULT_AUDIO_DISCONNECT_VOLUME_PERCENT
        );
        assert!(!audio.include_inactive_streams);
        assert!(audio.excluded_apps.is_empty());
        assert_eq!(audio.validate(), Ok(()));
    }

    #[test]
    fn clipboard_bounds_are_validated_independently() {
        assert_eq!(ClipboardConfiguration::default().validate(), Ok(()));

        for items in [0, MAX_CLIPBOARD_MAX_ITEMS + 1] {
            let mut configuration = ApplicationConfiguration::default();
            configuration.clipboard.max_items = items;
            assert_eq!(
                configuration.validate(),
                Err(ConfigurationError::InvalidClipboardMaxItems { items })
            );
        }

        let mut configuration = ApplicationConfiguration::default();
        configuration.clipboard.max_item_bytes = MIN_CLIPBOARD_ITEM_BYTES - 1;
        assert_eq!(
            configuration.validate(),
            Err(ConfigurationError::InvalidClipboardItemBytes {
                bytes: MIN_CLIPBOARD_ITEM_BYTES - 1
            })
        );

        let mut configuration = ApplicationConfiguration::default();
        configuration.clipboard.max_image_bytes = MAX_CLIPBOARD_IMAGE_BYTES + 1;
        assert_eq!(
            configuration.validate(),
            Err(ConfigurationError::InvalidClipboardImageBytes {
                bytes: MAX_CLIPBOARD_IMAGE_BYTES + 1
            })
        );

        for entries in [0, MAX_CLIPBOARD_FILE_ENTRIES + 1] {
            let mut configuration = ApplicationConfiguration::default();
            configuration.clipboard.max_file_entries = entries;
            assert_eq!(
                configuration.validate(),
                Err(ConfigurationError::InvalidClipboardFileEntries { entries })
            );
        }

        let mut configuration = ApplicationConfiguration::default();
        configuration.clipboard.max_total_bytes = MIN_CLIPBOARD_ITEM_BYTES;
        configuration.clipboard.max_item_bytes = MIN_CLIPBOARD_ITEM_BYTES * 2;
        assert_eq!(
            configuration.validate(),
            Err(ConfigurationError::InvalidClipboardTotalBytes {
                bytes: MIN_CLIPBOARD_ITEM_BYTES
            })
        );

        let mut configuration = ApplicationConfiguration::default();
        configuration.clipboard.max_age_hours = MAX_CLIPBOARD_AGE_HOURS + 1;
        assert_eq!(
            configuration.validate(),
            Err(ConfigurationError::InvalidClipboardAgeHours {
                hours: MAX_CLIPBOARD_AGE_HOURS + 1
            })
        );

        let mut configuration = ApplicationConfiguration::default();
        configuration.clipboard.clear_seconds = MAX_CLIPBOARD_CLEAR_SECONDS + 1;
        assert_eq!(
            configuration.validate(),
            Err(ConfigurationError::InvalidClipboardClearSeconds {
                seconds: MAX_CLIPBOARD_CLEAR_SECONDS + 1
            })
        );

        for days in [
            MIN_CLIPBOARD_PINNED_MAX_AGE_DAYS - 1,
            MAX_CLIPBOARD_PINNED_MAX_AGE_DAYS + 1,
        ] {
            let mut configuration = ApplicationConfiguration::default();
            configuration.clipboard.pinned_max_age_days = days;
            assert_eq!(
                configuration.validate(),
                Err(ConfigurationError::InvalidClipboardPinnedMaxAgeDays { days }),
                "unlimited or overlong saved-pin retention is rejected"
            );
        }
    }

    #[test]
    fn clipboard_defaults_stay_bounded_memory_only_and_opt_in() {
        let clipboard = ApplicationConfiguration::default().clipboard;

        assert_eq!(clipboard.max_items, DEFAULT_CLIPBOARD_MAX_ITEMS);
        assert_eq!(clipboard.max_item_bytes, DEFAULT_CLIPBOARD_ITEM_BYTES);
        assert_eq!(clipboard.max_image_bytes, DEFAULT_CLIPBOARD_IMAGE_BYTES);
        assert_eq!(clipboard.max_file_entries, DEFAULT_CLIPBOARD_FILE_ENTRIES);
        assert_eq!(clipboard.max_total_bytes, DEFAULT_CLIPBOARD_TOTAL_BYTES);
        assert_eq!(clipboard.max_age_hours, DEFAULT_CLIPBOARD_AGE_HOURS);
        assert_eq!(
            clipboard.clear_seconds, 0,
            "the automatic selection clear is opt-in"
        );
        assert!(
            !clipboard.filter_sensitive,
            "sensitive filtering is opt-in because it has documented false positives"
        );
        assert!(clipboard.paste_plain_text);
        assert!(
            !clipboard.keep_pinned,
            "saving pins needs a second explicit opt-in"
        );
        assert_eq!(
            clipboard.pinned_max_age_days,
            DEFAULT_CLIPBOARD_PINNED_MAX_AGE_DAYS
        );
        assert_eq!(clipboard.validate(), Ok(()));
    }

    #[test]
    fn snippet_validation_covers_names_folders_triggers_content_and_variables() {
        let bounds = super::DEFAULT_SNIPPET_CONTENT_BYTES;
        let valid = Snippet::new(
            "Address",
            Some("Contact".to_string()),
            Some(";addr".to_string()),
            "123 Example Street\n{{date}}",
        );
        assert_eq!(valid.validate(bounds), Ok(()));

        assert_eq!(
            Snippet::new("   ", None, None, "x").validate(bounds),
            Err(SnippetError::EmptyName)
        );
        assert_eq!(
            Snippet::new("x".repeat(MAX_SNIPPET_NAME_CHARS + 1), None, None, "x").validate(bounds),
            Err(SnippetError::NameTooLong {
                name: "x".repeat(MAX_SNIPPET_NAME_CHARS + 1)
            })
        );
        assert_eq!(
            Snippet::new("a", Some("   ".to_string()), None, "x").validate(bounds),
            Err(SnippetError::EmptyFolder)
        );
        assert_eq!(
            Snippet::new("a", None, Some(";a b".to_string()), "x").validate(bounds),
            Err(SnippetError::TriggerContainsWhitespace {
                trigger: ";a b".to_string()
            })
        );
        assert_eq!(
            Snippet::new("a", None, Some(String::new()), "x").validate(bounds),
            Err(SnippetError::EmptyTrigger)
        );
        assert_eq!(
            Snippet::new("a", None, None, "x".repeat(20)).validate(8),
            Err(SnippetError::ContentTooLong {
                bytes: 20,
                maximum: 8
            })
        );
        assert_eq!(
            Snippet::new("a", None, None, "{{today}}").validate(bounds),
            Err(SnippetError::UnknownVariable {
                token: "{{today}}".to_string()
            })
        );
        assert_eq!(
            Snippet::new(
                "a",
                None,
                None,
                "{{date}} ".repeat(MAX_SNIPPET_VARIABLES + 1)
            )
            .validate(MAX_SNIPPET_CONTENT_BYTES),
            Err(SnippetError::TooManyVariables {
                maximum: MAX_SNIPPET_VARIABLES
            })
        );
    }

    #[test]
    fn snippet_variables_are_documented_tokens_with_clipboard_marked() {
        assert_eq!(SnippetVariable::ALL.len(), 6);
        assert_eq!(SnippetVariable::Date.token(), "{{date}}");
        assert_eq!(
            SnippetVariable::parse("{{clipboard}}"),
            Some(SnippetVariable::Clipboard)
        );
        assert_eq!(SnippetVariable::parse("{{nope}}"), None);
        let labels = SnippetVariable::ALL
            .iter()
            .map(|variable| (variable.token(), variable.label()))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            labels.len(),
            SnippetVariable::ALL.len(),
            "every variable has a unique token and a label"
        );

        assert!(variable_tokens("half {{date").is_empty());
        assert_eq!(
            variable_tokens("{{date}} and {{time}}"),
            vec!["{{date}}", "{{time}}"]
        );
    }

    #[test]
    fn snippet_configuration_bounds_are_enforced() {
        assert_eq!(SnippetConfiguration::default().validate(), Ok(()));

        for bytes in [0, MAX_SNIPPET_CONTENT_BYTES + 1] {
            let mut configuration = ApplicationConfiguration::default();
            configuration.snippets.max_content_bytes = bytes;
            assert_eq!(
                configuration.validate(),
                Err(ConfigurationError::InvalidSnippetContentBytes { bytes })
            );
        }

        let mut configuration = ApplicationConfiguration::default();
        configuration.snippets.clipboard_variable_bytes = MIN_SNIPPET_CLIPBOARD_BYTES - 1;
        assert_eq!(
            configuration.validate(),
            Err(ConfigurationError::InvalidSnippetClipboardBytes {
                bytes: MIN_SNIPPET_CLIPBOARD_BYTES - 1
            })
        );

        let mut configuration = ApplicationConfiguration::default();
        configuration.snippets.insert_timeout_millis = MAX_SNIPPET_INSERT_TIMEOUT_MILLIS + 1;
        assert_eq!(
            configuration.validate(),
            Err(ConfigurationError::InvalidSnippetInsertTimeout {
                millis: MAX_SNIPPET_INSERT_TIMEOUT_MILLIS + 1
            })
        );

        assert_eq!(
            ApplicationConfiguration::default()
                .snippets
                .max_content_bytes,
            super::DEFAULT_SNIPPET_CONTENT_BYTES
        );
        assert_eq!(
            SnippetConfiguration::default().preferred_provider,
            SnippetProviderPreference::Auto,
            "automatic selection never opts into input-group access"
        );
        assert_eq!(SnippetProviderPreference::ALL.len(), 4);
        assert_eq!(SnippetProviderPreference::Auto.executable(), None);
        assert_eq!(
            SnippetProviderPreference::Ydotool.executable(),
            Some("ydotool")
        );
    }

    #[test]
    fn monitor_readouts_must_be_non_empty_and_unique() {
        let mut empty = ApplicationConfiguration::default();
        empty.monitoring.readouts.clear();
        assert_eq!(
            empty.validate(),
            Err(ConfigurationError::DuplicateMonitorReadout)
        );

        let mut duplicate = ApplicationConfiguration::default();
        duplicate.monitoring.readouts = vec![MonitorReadout::Cpu, MonitorReadout::Cpu];
        assert_eq!(
            duplicate.validate(),
            Err(ConfigurationError::DuplicateMonitorReadout)
        );
    }

    #[test]
    fn alert_threshold_bounds_are_enforced_per_kind() {
        let mut cpu_at_max = ApplicationConfiguration::default();
        cpu_at_max
            .monitoring
            .alerts
            .rule_mut(AlertKind::Cpu)
            .threshold = MAX_ALERT_THRESHOLD_PERCENT;
        assert_eq!(cpu_at_max.validate(), Ok(()));

        let mut temperature_at_max = ApplicationConfiguration::default();
        temperature_at_max
            .monitoring
            .alerts
            .rule_mut(AlertKind::Temperature)
            .threshold = MAX_TEMPERATURE_ALERT_THRESHOLD_CELSIUS;
        assert_eq!(temperature_at_max.validate(), Ok(()));

        for threshold in [0.0, -1.0, MAX_ALERT_THRESHOLD_PERCENT + 1.0] {
            let mut configuration = ApplicationConfiguration::default();
            configuration
                .monitoring
                .alerts
                .rule_mut(AlertKind::Cpu)
                .threshold = threshold;
            assert_eq!(
                configuration.validate(),
                Err(ConfigurationError::InvalidAlertThreshold {
                    kind: AlertKind::Cpu,
                    threshold,
                })
            );
        }

        let mut over_temperature = ApplicationConfiguration::default();
        over_temperature
            .monitoring
            .alerts
            .rule_mut(AlertKind::Temperature)
            .threshold = MAX_TEMPERATURE_ALERT_THRESHOLD_CELSIUS + 1.0;
        assert_eq!(
            over_temperature.validate(),
            Err(ConfigurationError::InvalidAlertThreshold {
                kind: AlertKind::Temperature,
                threshold: MAX_TEMPERATURE_ALERT_THRESHOLD_CELSIUS + 1.0,
            })
        );

        let mut non_finite = ApplicationConfiguration::default();
        non_finite
            .monitoring
            .alerts
            .rule_mut(AlertKind::Memory)
            .threshold = f64::NAN;
        match non_finite.validate() {
            Err(ConfigurationError::InvalidAlertThreshold { kind, threshold }) => {
                assert_eq!(kind, AlertKind::Memory);
                assert!(threshold.is_nan());
            }
            other => panic!("unexpected validation result: {other:?}"),
        }
    }

    #[test]
    fn alert_sustain_sample_bounds_are_enforced() {
        for samples in [MIN_ALERT_SUSTAIN_SAMPLES, MAX_ALERT_SUSTAIN_SAMPLES] {
            let mut configuration = ApplicationConfiguration::default();
            configuration
                .monitoring
                .alerts
                .rule_mut(AlertKind::Disk)
                .sustain_samples = samples;
            assert_eq!(configuration.validate(), Ok(()));
        }

        for samples in [0, MAX_ALERT_SUSTAIN_SAMPLES + 1] {
            let mut configuration = ApplicationConfiguration::default();
            configuration
                .monitoring
                .alerts
                .rule_mut(AlertKind::Disk)
                .sustain_samples = samples;
            assert_eq!(
                configuration.validate(),
                Err(ConfigurationError::InvalidAlertSustainSamples {
                    kind: AlertKind::Disk,
                    samples,
                })
            );
        }
    }

    #[test]
    fn alert_cooldown_bound_is_enforced() {
        let mut accepted = ApplicationConfiguration::default();
        accepted
            .monitoring
            .alerts
            .rule_mut(AlertKind::Battery)
            .cooldown_seconds = MAX_ALERT_COOLDOWN_SECONDS;
        assert_eq!(accepted.validate(), Ok(()));

        let mut rejected = ApplicationConfiguration::default();
        rejected
            .monitoring
            .alerts
            .rule_mut(AlertKind::Battery)
            .cooldown_seconds = MAX_ALERT_COOLDOWN_SECONDS + 1;
        assert_eq!(
            rejected.validate(),
            Err(ConfigurationError::InvalidAlertCooldown {
                kind: AlertKind::Battery,
                seconds: MAX_ALERT_COOLDOWN_SECONDS + 1,
            })
        );
    }

    #[test]
    fn alert_sustain_durations_round_up_to_samples_within_bounds() {
        use std::time::Duration;
        assert_eq!(super::sustain_samples(Duration::from_secs(60), 1_000), 60);
        assert_eq!(super::sustain_samples(Duration::from_secs(60), 2_500), 24);
        assert_eq!(
            super::sustain_samples(Duration::from_secs(5), 2_000),
            3,
            "rounds up"
        );
        assert_eq!(super::sustain_samples(Duration::ZERO, 1_000), 1);
        assert_eq!(
            super::sustain_samples(Duration::from_secs(3_600), 1_000),
            MAX_ALERT_SUSTAIN_SAMPLES
        );

        let mut monitoring = super::MonitorConfiguration {
            refresh_interval_millis: 500,
            ..Default::default()
        };
        monitoring.set_alert_sustain(AlertKind::Temperature, Duration::from_secs(30));
        assert_eq!(monitoring.alerts.temperature.sustain_samples, 60);
        assert_eq!(
            monitoring.alert_sustain(AlertKind::Temperature),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn alert_kind_labels_and_units_are_stable() {
        assert_eq!(
            AlertKind::ALL
                .iter()
                .map(|kind| kind.label())
                .collect::<Vec<_>>(),
            vec!["CPU", "Temperature", "Memory", "Disk", "Battery"]
        );
        assert_eq!(
            AlertKind::ALL
                .iter()
                .map(|kind| kind.unit())
                .collect::<Vec<_>>(),
            vec!["%", "°C", "%", "%", "%"]
        );
        assert!(AlertKind::ALL[..4].iter().all(|kind| kind.alerts_above()));
        assert!(!AlertKind::Battery.alerts_above());
    }

    #[test]
    fn shortcut_triggers_parse_canonically_and_require_a_modifier() {
        let trigger = super::ShortcutTrigger::parse("logo + Ctrl+F12").expect("valid trigger");
        assert!(trigger.modifiers.logo && trigger.modifiers.ctrl);
        assert!(!trigger.modifiers.alt && !trigger.modifiers.shift);
        assert_eq!(
            trigger.to_string(),
            "CTRL+LOGO+F12",
            "modifiers print in one order"
        );
        assert_eq!(
            super::ShortcutTrigger::parse(&trigger.to_string()),
            Ok(trigger)
        );

        for invalid in [
            "m",
            "CTRL+",
            "CTRL+CTRL+m",
            "HYPER+m",
            "CTRL+m+n",
            "CTRL+m!",
            "",
        ] {
            assert_eq!(
                super::ShortcutTrigger::parse(invalid),
                Err(ConfigurationError::InvalidShortcutTrigger {
                    trigger: invalid.to_owned()
                }),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn shortcut_configuration_rejects_bad_ids_duplicates_and_excess() {
        let binding = |command: &str, trigger: &str| super::ShortcutBinding {
            command: command.to_owned(),
            trigger: trigger.to_owned(),
        };
        assert_eq!(super::ShortcutConfiguration::default().validate(), Ok(()));

        let config = |bindings| super::ShortcutConfiguration { bindings };
        assert!(matches!(
            config(vec![binding("Window.Show", "CTRL+k")]).validate(),
            Err(ConfigurationError::InvalidShortcutCommand { .. })
        ));
        assert!(matches!(
            config(vec![binding("windows.switcher", "ALT+Tab")]).validate(),
            Err(ConfigurationError::ReservedShortcutTrigger { .. })
        ));
        assert!(matches!(
            config(vec![
                binding("window.show", "CTRL+k"),
                binding("window.show", "CTRL+j")
            ])
            .validate(),
            Err(ConfigurationError::DuplicateShortcutCommand { .. })
        ));
        assert!(matches!(
            config(vec![
                binding("window.show", "CTRL+ALT+k"),
                binding("app.quit", "alt+ctrl+K")
            ])
            .validate(),
            Err(ConfigurationError::DuplicateShortcutTrigger { .. }),
        ));
        let many = (0..=super::MAX_SHORTCUT_BINDINGS)
            .map(|index| binding(&format!("command.{index}"), &format!("CTRL+F{}", index + 1)))
            .collect();
        assert!(matches!(
            config(many).validate(),
            Err(ConfigurationError::TooManyShortcutBindings { .. })
        ));
    }
    #[test]
    fn setting_a_binding_replaces_adds_removes_and_refuses_taken_keys() {
        let trigger = |text: &str| super::ShortcutTrigger::parse(text).unwrap();
        let commands = |config: &super::ShortcutConfiguration| {
            config
                .bindings
                .iter()
                .map(|binding| format!("{}={}", binding.command, binding.trigger))
                .collect::<Vec<_>>()
        };
        let mut config = super::ShortcutConfiguration::default();

        config
            .set_binding("microphone.toggle-mute", Some(&trigger("CTRL+ALT+F9")))
            .unwrap();
        config
            .set_binding("clipboard.quick-paste", Some(&trigger("LOGO+ALT+v")))
            .unwrap();
        config.set_binding("window.show", None).unwrap();
        assert_eq!(
            commands(&config),
            [
                "microphone.toggle-mute=CTRL+ALT+F9",
                "audio.output-next=LOGO+ALT+o",
                "clipboard.quick-paste=ALT+LOGO+v",
            ],
            "a change keeps its place, a new binding goes last, a removal leaves the rest"
        );
        assert_eq!(config.validate(), Ok(()));

        assert_eq!(
            config.set_binding("app.quit", Some(&trigger("alt+logo+V"))),
            Err(super::ShortcutEditError::InUse {
                command: "clipboard.quick-paste".to_owned()
            }),
            "keys compare regardless of order and case"
        );
        assert_eq!(
            config.set_binding("clipboard.quick-paste", Some(&trigger("LOGO+v"))),
            Ok(()),
            "a command may move to a key only it held"
        );

        for (combination, shortcut) in [
            ("ALT+Tab", "Alt+Tab"),
            ("alt+shift+tab", "Alt+Tab"),
            ("LOGO+Tab", "Super+Tab"),
            ("super+shift+TAB", "Super+Tab"),
        ] {
            assert_eq!(
                config.set_binding(
                    "windows.switcher",
                    Some(&super::ShortcutTrigger::parse(combination).unwrap())
                ),
                Err(super::ShortcutEditError::Reserved {
                    desktop_shortcut: shortcut
                }),
                "{combination} belongs to the desktop switcher"
            );
        }
        for accepted in ["CTRL+ALT+Tab", "LOGO+w", "LOGO+SHIFT+w"] {
            assert_eq!(
                config.set_binding(
                    "windows.switcher",
                    Some(&super::ShortcutTrigger::parse(accepted).unwrap())
                ),
                Ok(()),
                "{accepted} is a free combination"
            );
        }

        let mut full = super::ShortcutConfiguration {
            bindings: Vec::new(),
        };
        for index in 0..super::MAX_SHORTCUT_BINDINGS {
            full.set_binding(
                &format!("command.{index}"),
                Some(&trigger(&format!("CTRL+F{}", index + 1))),
            )
            .unwrap();
        }
        assert_eq!(
            full.set_binding("one.more", Some(&trigger("CTRL+ALT+x"))),
            Err(super::ShortcutEditError::Full)
        );
        assert_eq!(full.validate(), Ok(()));
    }

    #[test]
    fn quick_panel_favorites_are_bounded_shaped_and_unique() {
        let valid = super::QuickPanelConfiguration {
            favorites: vec!["command-bar.open".to_owned()],
        };
        assert_eq!(valid.validate(), Ok(()));
        let duplicate = super::QuickPanelConfiguration {
            favorites: vec!["command-bar.open".to_owned(), "command-bar.open".to_owned()],
        };
        assert!(matches!(
            duplicate.validate(),
            Err(super::ConfigurationError::DuplicateQuickPanelFavorite { .. })
        ));
        let malformed = super::QuickPanelConfiguration {
            favorites: vec!["Window.Show".to_owned()],
        };
        assert!(matches!(
            malformed.validate(),
            Err(super::ConfigurationError::InvalidQuickPanelFavorite { .. })
        ));
        let too_many = super::QuickPanelConfiguration {
            favorites: (0..=super::MAX_QUICK_PANEL_FAVORITES)
                .map(|index| format!("tool-{index}"))
                .collect(),
        };
        assert!(matches!(
            too_many.validate(),
            Err(super::ConfigurationError::TooManyQuickPanelFavorites { .. })
        ));
    }
}
