//! Command bar runtime features.

use super::*;
use kestrel_services::update_install::InstallPhase;

#[derive(Clone, Copy)]
struct ToolAvailability {
    capture_running: bool,
    has_capture: bool,
    text_running: bool,
    qr_running: bool,
    color_running: bool,
    recording_running: bool,
    recording_active: bool,
    recording_source: Option<kestrel_platform::recording::RecordingSource>,
    scratchpad_running: bool,
    shelf_running: bool,
    keep_awake_running: bool,
    keep_awake_active: bool,
}

impl ApplicationRuntime {
    pub(super) fn scan_command_applications(
        configuration: &ApplicationConfiguration,
    ) -> Vec<ApplicationEntry> {
        if !configuration.command_bar.enable_applications {
            return Vec::new();
        }
        scan_applications(&application_directories(
            std::env::var_os("XDG_DATA_HOME").as_deref(),
            std::env::var_os("XDG_DATA_DIRS").as_deref(),
            std::env::var_os("HOME").as_deref(),
        ))
    }

    pub(super) fn application_items(applications: &[ApplicationEntry]) -> Vec<CommandItem> {
        let mut items = Vec::new();
        for (index, application) in applications.iter().enumerate() {
            items.push(CommandItem::new(
                format!("application:{}", application.id),
                CommandSource::Application,
                application.name.clone(),
                application
                    .comment
                    .clone()
                    .unwrap_or_else(|| "Application".to_string()),
                kestrel_services::command_bar::CommandAction::OpenApplication { index },
            ));
            for action in &application.actions {
                items.push(CommandItem::new(
                    format!("app-action:{}:{}", application.id, action.id),
                    CommandSource::AppAction,
                    format!("{}: {}", application.name, action.name),
                    "Desktop application action",
                    kestrel_services::command_bar::CommandAction::OpenApplicationAction {
                        index,
                        action_id: action.id.clone(),
                    },
                ));
            }
        }
        items
    }

    pub(super) fn feature_items(registry: &FeatureRegistry) -> Vec<CommandItem> {
        registry
            .registrations()
            .filter(|registration| registration.feature.configurable)
            .flat_map(|registration| {
                let enabled = registration.enabled;
                let feature_id = registration.feature.id;
                let label = registration.feature.label;
                [
                    CommandItem::new(
                        format!("feature-open:{feature_id}"),
                        CommandSource::Feature,
                        format!("Open {label}"),
                        "Go to the page that hosts it",
                        kestrel_services::command_bar::CommandAction::OpenFeature {
                            feature_id: feature_id.to_owned(),
                        },
                    )
                    .with_keywords(["feature", feature_id, label, "open", "page", "settings"]),
                    CommandItem::new(
                        format!("feature:{feature_id}"),
                        CommandSource::Feature,
                        format!("Turn {} {label}", if enabled { "off" } else { "on" }),
                        format!("Feature {feature_id}"),
                        kestrel_services::command_bar::CommandAction::SetFeatureEnabled {
                            feature_id: feature_id.to_owned(),
                            enabled: !enabled,
                        },
                    )
                    .with_keywords(["feature", feature_id, label]),
                ]
            })
            .collect()
    }

    fn tool_items(&self) -> Vec<CommandItem> {
        let running = |feature_id: &str| {
            self.registry
                .registrations()
                .any(|registration| registration.feature.id == feature_id && registration.running)
        };
        let recording_source = self
            .recording_detection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(RecordingDetection::sources)
            .and_then(|sources| {
                sources
                    .iter()
                    .copied()
                    .find(|source| *source == kestrel_platform::recording::RecordingSource::Screen)
                    .or_else(|| sources.first().copied())
            });
        Self::tool_items_for(ToolAvailability {
            capture_running: running(CAPTURE_ID),
            has_capture: !self.capture.snapshot().entries.is_empty(),
            text_running: running("capture.text"),
            qr_running: running("capture.qr"),
            color_running: running("capture.color"),
            recording_running: running(RECORDING_ID),
            recording_active: self.recording.snapshot().phase.is_active(),
            recording_source,
            scratchpad_running: running(SCRATCHPAD_ID),
            shelf_running: running(SHELF_ID),
            keep_awake_running: running(kestrel_platform::quick_toggles::KEEP_AWAKE_ID),
            keep_awake_active: self.keep_awake_is_active(),
        })
        .into_iter()
        .chain(self.update_items())
        .collect()
    }

    /// One command per explicit update step, offered only in its phase.
    fn update_items(&self) -> Vec<CommandItem> {
        let version = self.update_offer().map(|offer| offer.version.to_string());
        Self::update_items_for(
            &self.update_install_state(),
            version.as_deref(),
            self.can_self_update(),
        )
    }

    fn update_items_for(
        phase: &InstallPhase,
        version: Option<&str>,
        can_self_update: bool,
    ) -> Vec<CommandItem> {
        let item =
            |id: &str, title: String, subtitle: &str, action: &str, keywords: &[&'static str]| {
                CommandItem::new(
                    id,
                    CommandSource::Kestrel,
                    title,
                    subtitle,
                    kestrel_services::command_bar::CommandAction::Kestrel(action.to_owned()),
                )
                .with_keywords(keywords.iter().copied())
            };
        match phase {
            InstallPhase::Idle => match (version, can_self_update) {
                (Some(version), true) => vec![item(
                    "kestrel:update-get",
                    format!("Get update {version}"),
                    "Download it and check the release signature",
                    "update.get",
                    &["update", "download", "install", "appimage", "version"],
                )],
                _ => Vec::new(),
            },
            InstallPhase::Downloading { .. } | InstallPhase::Verifying => vec![item(
                "kestrel:update-cancel",
                "Cancel update download".to_owned(),
                "Stop the download and remove its temporary files",
                "update.cancel",
                &["update", "download", "cancel", "stop"],
            )],
            InstallPhase::Ready { .. } => vec![item(
                "kestrel:update-install",
                "Install update and restart".to_owned(),
                "Install the checked AppImage and restart into it",
                "update.install",
                &["update", "install", "restart", "appimage"],
            )
            .with_destructive(
                "Install update and restart",
                "Replaces this AppImage with the checked update and restarts Kestrel. A running recording is saved and stopped.",
            )],
            InstallPhase::Installed { .. } | InstallPhase::Failed(_) => Vec::new(),
        }
    }

    fn tool_items_for(availability: ToolAvailability) -> Vec<CommandItem> {
        let ToolAvailability {
            capture_running,
            has_capture,
            text_running,
            qr_running,
            color_running,
            recording_running,
            recording_active,
            recording_source,
            scratchpad_running,
            shelf_running,
            keep_awake_running,
            keep_awake_active,
        } = availability;
        let mut items = Vec::new();
        if capture_running {
            items.push(
                CommandItem::new(
                    "kestrel:capture-screenshot",
                    CommandSource::Kestrel,
                    "Take screenshot",
                    "Capture an area, window, or screen",
                    kestrel_services::command_bar::CommandAction::Kestrel(
                        "capture.screenshot".to_owned(),
                    ),
                )
                .with_keywords(["screenshot", "capture", "screen", "grab"]),
            );
            if has_capture {
                items.push(
                    CommandItem::new(
                        "kestrel:edit-last-screenshot",
                        CommandSource::Kestrel,
                        "Edit last screenshot",
                        "Open the most recent capture in the editor",
                        kestrel_services::command_bar::CommandAction::Kestrel(
                            "capture.edit-last".to_owned(),
                        ),
                    )
                    .with_keywords([
                        "screenshot",
                        "capture",
                        "edit",
                        "latest",
                        "last",
                    ]),
                );
            }
        }
        for (enabled, feature_id, title, subtitle, action, keywords) in [
            (
                text_running,
                "capture.text",
                "Read text",
                "Read text from part of the screen",
                "capture.text",
                &["text", "ocr", "read", "screen"][..],
            ),
            (
                qr_running,
                "capture.qr",
                "Read QR code",
                "Read a QR code from the screen",
                "capture.qr",
                &["qr", "code", "read", "scan"][..],
            ),
            (
                color_running,
                "capture.color",
                "Pick color",
                "Pick a color from the screen",
                "capture.color",
                &["colour", "color", "picker", "eyedropper", "screen"][..],
            ),
        ] {
            if enabled {
                items.push(
                    CommandItem::new(
                        format!("kestrel:{feature_id}"),
                        CommandSource::Kestrel,
                        title,
                        subtitle,
                        kestrel_services::command_bar::CommandAction::Kestrel(action.to_owned()),
                    )
                    .with_keywords(keywords.iter().copied()),
                );
            }
        }
        if recording_running {
            if recording_active {
                items.push(
                    CommandItem::new(
                        "kestrel:recording",
                        CommandSource::Kestrel,
                        "Stop recording",
                        "Stop and save the current screen recording",
                        kestrel_services::command_bar::CommandAction::Kestrel(
                            "recording.stop".to_owned(),
                        ),
                    )
                    .with_keywords(["recording", "screen", "video", "stop"]),
                );
            } else if recording_source.is_some() {
                items.push(
                    CommandItem::new(
                        "kestrel:recording",
                        CommandSource::Kestrel,
                        "Start recording",
                        "Record a screen, window, or area",
                        kestrel_services::command_bar::CommandAction::Kestrel(
                            "recording.start".to_owned(),
                        ),
                    )
                    .with_keywords(["recording", "screen", "video", "start"]),
                );
            }
        }
        if scratchpad_running {
            items.push(
                CommandItem::new(
                    "kestrel:scratchpad",
                    CommandSource::Kestrel,
                    "Open scratchpad",
                    "Open the private scratchpad editor",
                    kestrel_services::command_bar::CommandAction::Kestrel(
                        "scratchpad.open".to_owned(),
                    ),
                )
                .with_keywords(["scratchpad", "notes", "note", "pad"]),
            );
        }
        if shelf_running {
            for (id, title, subtitle, action, keywords, destructive) in [
                (
                    "kestrel:shelf-open",
                    "Open shelf",
                    "Keep files, text, and links ready to drag into another app",
                    "shelf.open",
                    &["shelf", "floating", "files", "links", "drop"][..],
                    None,
                ),
                (
                    "kestrel:shelf-page",
                    "Show Shelf page",
                    "Open the shelf's page in the main window",
                    "shelf.page",
                    &["shelf", "page", "settings", "files", "links"][..],
                    None,
                ),
                (
                    "kestrel:shelf-add-clipboard",
                    "Add clipboard to shelf",
                    "Add the current clipboard text, link, or files to the shelf",
                    "shelf.add-clipboard",
                    &["shelf", "clipboard", "paste", "copy"][..],
                    None,
                ),
                (
                    "kestrel:shelf-clear",
                    "Clear shelf",
                    "Remove every unpinned shelf entry",
                    "shelf.clear",
                    &["shelf", "clear", "empty", "remove"][..],
                    Some((
                        "Clear shelf",
                        "Removes every unpinned shelf entry. This cannot be undone.",
                    )),
                ),
            ] {
                let item = CommandItem::new(
                    id,
                    CommandSource::Kestrel,
                    title,
                    subtitle,
                    kestrel_services::command_bar::CommandAction::Kestrel(action.to_owned()),
                )
                .with_keywords(keywords.iter().copied());
                let item = match destructive {
                    Some((action, effect)) => item.with_destructive(action, effect),
                    None => item,
                };
                items.push(item);
            }
        }
        if keep_awake_running {
            for duration in kestrel_core::KEEP_AWAKE_PRESETS {
                let suffix = duration.command_suffix();
                let title = match duration {
                    kestrel_core::KeepAwakeDuration::UntilStopped => {
                        "Keep awake until turned off".to_owned()
                    }
                    kestrel_core::KeepAwakeDuration::For(_) => {
                        format!("Keep awake for {}", duration.label())
                    }
                };
                items.push(
                    CommandItem::new(
                        format!("kestrel:keep-awake-start-{suffix}"),
                        CommandSource::Kestrel,
                        title,
                        "Keep the computer from sleeping",
                        kestrel_services::command_bar::CommandAction::Kestrel(format!(
                            "keep-awake.start-{suffix}"
                        )),
                    )
                    .with_keywords(["keep awake", "sleep", "power", "inhibit"]),
                );
            }
            if keep_awake_active {
                items.push(
                    CommandItem::new(
                        "kestrel:keep-awake-stop",
                        CommandSource::Kestrel,
                        "Stop keeping awake",
                        "Let the computer sleep and lock again",
                        kestrel_services::command_bar::CommandAction::Kestrel(
                            "keep-awake.stop".to_owned(),
                        ),
                    )
                    .with_keywords(["keep awake", "sleep", "power", "stop"]),
                );
            }
        }
        items
    }

    fn rebuild_command_feature_items(&mut self) {
        self.command_feature_items = Self::feature_items(&self.registry);
        self.command_feature_items.extend(self.tool_items());
        self.command_feature_items.extend(self.output_port_items());
    }

    /// Port entries for outputs with more than one port.
    fn output_port_items(&self) -> Vec<CommandItem> {
        if !self.audio_mixer_is_running() {
            return Vec::new();
        }
        Self::output_port_items_for(self.audio_mixer.latest())
    }

    fn output_port_items_for(snapshot: &AudioSnapshot) -> Vec<CommandItem> {
        let mut items = Vec::new();
        for output in &snapshot.outputs {
            if output.ports.len() < 2 {
                continue;
            }
            for port in kestrel_services::audio::eligible_ports(&output.ports) {
                if output.active_port.as_deref() == Some(port.name.as_str()) {
                    continue;
                }
                items.push(
                    CommandItem::new(
                        format!("kestrel:output-port:{}:{}", output.id, port.name),
                        CommandSource::Kestrel,
                        format!("Switch to {} ({})", port.description, output.description),
                        "Audio output port",
                        kestrel_services::command_bar::CommandAction::SetOutputPort {
                            output_id: output.id,
                            port: port.name.clone(),
                        },
                    )
                    .with_keywords([
                        "audio",
                        "output",
                        "port",
                        "speaker",
                        "headphones",
                    ]),
                );
            }
        }
        items
    }

    pub(super) fn snippet_items(library: &SnippetLibrary) -> Vec<CommandItem> {
        library
            .snippets()
            .iter()
            .map(|snippet| {
                CommandItem::new(
                    format!("snippet:{}", snippet.name),
                    CommandSource::Snippet,
                    snippet.name.clone(),
                    snippet
                        .folder
                        .clone()
                        .unwrap_or_else(|| "Snippet".to_string()),
                    kestrel_services::command_bar::CommandAction::Kestrel(format!(
                        "insert_snippet:{}",
                        snippet.name
                    )),
                )
                .with_keywords(["snippet", "text"])
                .with_trigger(snippet.trigger.clone())
            })
            .collect()
    }

    /// Enables file search only with a configured root.
    pub(super) fn providers_from_configuration(
        configuration: &ApplicationConfiguration,
    ) -> EnabledProviders {
        EnabledProviders {
            applications: configuration.command_bar.enable_applications,
            files: configuration.command_bar.enable_files
                && !configuration.command_bar.file_roots.is_empty(),
            scripts: configuration.command_bar.enable_scripts,
            emoji: configuration.command_bar.enable_emoji,
            windows: configuration.command_bar.enable_windows,
            clipboard: configuration.command_bar.enable_clipboard,
            // Snippets follow their own feature lifecycle.
            snippets: true,
        }
    }

    pub(super) fn rebuild_command_index(&mut self) {
        self.command_index = CommandIndex::new(
            Self::snippet_items(&self.snippet_library),
            &self.command_scripts,
        );
        self.command_application_items = Self::application_items(&self.command_applications);
        self.rebuild_command_feature_items();
    }

    pub fn command_ranking(&self) -> &CommandRanking {
        &self.command_ranking
    }

    pub fn command_launcher_name(&self) -> Option<&str> {
        self.command_launcher
            .as_ref()
            .map(ExternalLauncher::handler_name)
    }

    pub fn command_bar_running(&self) -> bool {
        self.registry
            .registrations()
            .any(|registration| registration.feature.id == COMMAND_BAR_ID && registration.running)
    }

    /// Gates effects while stopped, keeping stale requests inactive.
    fn require_command_bar(&self) -> Result<(), String> {
        if self.command_bar_running() {
            Ok(())
        } else {
            Err("the command bar is not running; enable commands.bar in the Feature Hub".to_owned())
        }
    }

    /// Records the front window before the bar takes focus; compositors may
    /// stop reporting it as active while an overlay holds the keyboard.
    pub fn remember_front_window(&mut self) {
        let windows = {
            let mut slot = self
                .window_provider
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match slot.as_mut() {
                Some(provider) => provider.windows(),
                None => return,
            }
        };
        let windows = match windows {
            Ok(windows) => windows,
            Err(error) => {
                let _ = self.disconnect_window_provider(&error);
                return;
            }
        };
        if self.window_switcher_running() {
            self.last_known_windows = windows.clone();
        }
        self.record_window_focus(&windows);
        if let Some(front) = windows
            .iter()
            .find(|window| window.active && !is_kestrel_window(window.app_id.as_deref()))
        {
            self.last_external_active = Some(front.handle);
        }
    }

    fn window_items(&mut self) -> Vec<CommandItem> {
        let Some(backend) = self.window_provider_backend else {
            return Vec::new();
        };
        let snapshot = {
            let mut slot = self
                .window_provider
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            slot.as_mut().map(|provider| provider.windows())
        };
        let snapshot = match snapshot {
            Some(Ok(snapshot)) => snapshot,
            Some(Err(error)) => {
                // The connection is not reused; a capability refresh reconnects.
                let _ = self.disconnect_window_provider(&error);
                return Vec::new();
            }
            None => return Vec::new(),
        };
        if self.window_switcher_running() {
            self.last_known_windows = snapshot.clone();
        }
        self.record_window_focus(&snapshot);
        let mut items = Vec::new();
        for window in snapshot {
            if is_kestrel_window(window.app_id.as_deref()) {
                continue;
            }
            if window.active {
                self.last_external_active = Some(window.handle);
            }
            let app = window
                .app_id
                .clone()
                .unwrap_or_else(|| "Unknown app".to_owned());
            items.push(CommandItem::new(
                format!("window:{}", window.handle.0),
                CommandSource::Window,
                window.title,
                format!("{app} · {}", backend.label()),
                kestrel_services::command_bar::CommandAction::ActivateWindow(window.handle.0),
            ));
        }
        items
    }

    fn clipboard_items(&self, query: &str) -> Vec<CommandItem> {
        let Some(Ok(matches)) = self.clipboard_search(query, 8) else {
            return Vec::new();
        };
        matches
            .into_iter()
            .map(|entry| {
                let preview = entry
                    .preview
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(160)
                    .collect::<String>();
                CommandItem::new(
                    format!("clipboard:{}", entry.id),
                    CommandSource::Clipboard,
                    preview,
                    format!("Clipboard entry {}", entry.id),
                    kestrel_services::command_bar::CommandAction::CopyClipboardEntry {
                        item_id: entry.id,
                    },
                )
            })
            .collect()
    }

    /// Returns no results when stopped; snippets follow their own lifecycle.
    pub fn command_search(
        &mut self,
        query: &str,
        now: &kestrel_platform::snippets::LocalTime,
    ) -> Vec<CommandResult> {
        if !self.command_bar_running() {
            return Vec::new();
        }
        self.rebuild_command_feature_items();
        let providers = EnabledProviders {
            snippets: self.snippets_running(),
            ..self.command_providers
        };
        let files = if self.command_providers.files {
            search_roots(
                &self.command_file_roots,
                query,
                kestrel_core::MAX_COMMAND_FILE_DEPTH,
                kestrel_core::MAX_COMMAND_FILE_ENTRIES,
                8,
            )
        } else {
            Vec::new()
        };
        let windows = if providers.windows {
            self.window_items()
        } else {
            Vec::new()
        };
        let clipboard = if providers.clipboard {
            self.clipboard_items(query)
        } else {
            Vec::new()
        };
        self.command_index.search(SearchInput {
            query,
            max_results: self.command_max_results,
            providers,
            applications: &self.command_application_items,
            files: &files,
            windows: &windows,
            clipboard: &clipboard,
            features: &self.command_feature_items,
            now: Some(now),
            ranking: &self.command_ranking,
            configured_scripts: &self.command_scripts,
        })
    }

    pub fn record_command_use(&mut self, id: &str) -> Result<(), String> {
        self.require_command_bar()?;
        self.command_ranking.record_use(id);
        self.persist_command_ranking()
    }

    pub fn set_command_pinned(&mut self, id: &str, pinned: bool) -> Result<(), String> {
        self.require_command_bar()?;
        self.command_ranking.set_pinned(id, pinned);
        self.persist_command_ranking()
    }

    pub fn reset_command_ranking(&mut self) -> Result<(), String> {
        self.require_command_bar()?;
        self.command_ranking.reset();
        self.persist_command_ranking()
    }

    fn persist_command_ranking(&self) -> Result<(), String> {
        let Some(path) = self.command_ranking_path.as_deref() else {
            return Err(
                "no writable ranking file is available; set XDG_DATA_HOME or HOME".to_owned(),
            );
        };
        crate::command_bar::save_ranking(path, &self.command_ranking)
    }

    /// Shared access prevents copying from disturbing history ownership.
    pub fn copy_to_clipboard(&mut self, text: &str) -> Result<(), String> {
        self.require_command_bar()?;
        let backend = self
            .session_clipboard
            .as_mut()
            .ok_or_else(|| "no clipboard connection is available for this session".to_string())?;
        backend.write_text(text).map_err(|error| error.to_string())
    }

    pub fn run_command_script(&self, index: usize) -> Result<ScriptOutcome, String> {
        self.require_command_bar()?;
        let script = self
            .command_scripts
            .get(index)
            .ok_or_else(|| format!("script {index} is not configured"))?;
        let path_env = std::env::var_os("PATH");
        run_script(script, path_env.as_deref()).map_err(|error| error.to_string())
    }

    pub fn activate_command_window(&mut self, handle: u64) -> Result<(), String> {
        self.require_command_bar()?;
        let mut slot = self
            .window_provider
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let provider = slot
            .as_mut()
            .ok_or_else(|| "window provider is unavailable".to_owned())?;
        let backend = provider.backend();
        provider
            .activate(WindowHandle(handle))
            .map_err(|error| match error.kind {
                WindowErrorKind::Unsupported => {
                    format!("{} cannot activate windows", backend.label())
                }
                _ => error.to_string(),
            })
    }

    pub fn launch_command_application_action(
        &self,
        index: usize,
        action_id: &str,
    ) -> Result<(), String> {
        self.require_command_bar()?;
        let application = self
            .command_applications
            .get(index)
            .ok_or_else(|| format!("application {index} is no longer available"))?;
        launch_desktop_action(application, action_id).map_err(|error| error.to_string())
    }

    /// Hides the application when it is in front, restores it when it has a
    /// window, and launches it otherwise.
    pub fn launch_command_application(
        &mut self,
        index: usize,
    ) -> Result<ApplicationWindowDecision, String> {
        self.require_command_bar()?;
        let application = self
            .command_applications
            .get(index)
            .cloned()
            .ok_or_else(|| format!("application {index} is no longer available"))?;
        // Without a readable window list the application is simply launched.
        let provider_result = {
            let mut slot = self
                .window_provider
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            slot.as_mut().map(|provider| provider.windows())
        };
        let snapshot = match provider_result {
            Some(Ok(snapshot)) => {
                if self.window_switcher_running() {
                    self.last_known_windows = snapshot.clone();
                }
                snapshot
            }
            Some(Err(error)) => {
                let _ = self.disconnect_window_provider(&error);
                Vec::new()
            }
            None => Vec::new(),
        };
        self.record_window_focus(&snapshot);
        let mut external = Vec::with_capacity(snapshot.len());
        for window in snapshot {
            if is_kestrel_window(window.app_id.as_deref()) {
                continue;
            }
            if window.active {
                self.last_external_active = Some(window.handle);
            }
            external.push(window);
        }
        let decision =
            decide_application_window_action(&external, self.last_external_active, &application);
        match decision {
            ApplicationWindowDecision::Hide(handle) if self.window_provider_backend.is_some() => {
                let mut slot = self
                    .window_provider
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let provider = slot
                    .as_mut()
                    .ok_or_else(|| "window provider is unavailable".to_owned())?;
                if !provider.backend().can_minimize() {
                    return Err(format!(
                        "{} cannot minimize windows",
                        provider.backend().label()
                    ));
                }
                provider
                    .minimize(handle)
                    .map_err(|error| error.to_string())?;
            }
            ApplicationWindowDecision::Restore(handle)
                if self.window_provider_backend.is_some() =>
            {
                let mut slot = self
                    .window_provider
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let provider = slot
                    .as_mut()
                    .ok_or_else(|| "window provider is unavailable".to_owned())?;
                provider
                    .activate(handle)
                    .map_err(|error| error.to_string())?;
            }
            _ => {
                launch_desktop_entry(&application).map_err(|error| error.to_string())?;
                return Ok(ApplicationWindowDecision::Launch);
            }
        }
        Ok(decision)
    }

    pub fn open_command_target(&self, target: &str) -> Result<(), String> {
        self.require_command_bar()?;
        let launcher = self
            .command_launcher
            .as_ref()
            .ok_or_else(|| "no desktop open handler is available".to_string())?;
        launcher.open(target).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::application;
    use super::*;
    use kestrel_core::Snippet;
    use kestrel_platform::snippets::SystemClock;
    use kestrel_services::command_bar::{CommandAction, CommandSource};
    #[test]
    fn a_disabled_command_bar_neither_searches_nor_acts() {
        let mut runtime = ApplicationRuntime::new(&ApplicationConfiguration::default(), None)
            .expect("runtime builds");
        runtime.start();
        let now = SystemClock.local_time();

        assert!(!runtime.command_bar_running());
        runtime.command_ranking.set_pinned("kestrel:refresh", true);
        assert!(
            runtime.command_search("refresh", &now).is_empty(),
            "a stopped command bar ranks nothing"
        );
        for error in [
            runtime
                .run_command_script(0)
                .expect_err("scripts are gated"),
            runtime
                .launch_command_application(0)
                .expect_err("launching is gated"),
            runtime
                .open_command_target("https://example.com")
                .expect_err("opening is gated"),
            runtime
                .copy_to_clipboard("value")
                .expect_err("copying is gated"),
            runtime
                .set_command_pinned("kestrel:other", true)
                .expect_err("pinning is gated"),
            runtime
                .record_command_use("kestrel:other")
                .expect_err("recording a use is gated"),
            runtime
                .reset_command_ranking()
                .expect_err("resetting is gated"),
        ] {
            assert!(error.contains("not running"), "unexpected error: {error}");
        }
        assert!(
            runtime.command_ranking().is_pinned("kestrel:refresh"),
            "a refused reset leaves the seeded ranking untouched"
        );
        assert!(
            !runtime.command_ranking().is_pinned("kestrel:other"),
            "a refused pin adds nothing"
        );
    }
    #[test]
    fn an_enabled_command_bar_ranks_but_hides_snippets_while_they_are_stopped() {
        let mut configuration = ApplicationConfiguration::default();
        configuration
            .set_feature_enabled(COMMAND_BAR_ID, true)
            .expect("feature ID is valid");
        let mut runtime = ApplicationRuntime::new(&configuration, None).expect("runtime builds");
        runtime.start();
        let now = SystemClock.local_time();
        assert!(runtime.command_bar_running());
        assert!(!runtime.snippets_running());

        runtime
            .snippet_library
            .upsert(
                Snippet::new("Zq Greeting", None, None, "hello"),
                runtime.snippet_policy,
            )
            .expect("snippet is valid");
        runtime.rebuild_command_index();

        assert!(
            runtime
                .command_search("refresh", &now)
                .iter()
                .any(|result| result.item.id == "kestrel:refresh"),
            "portable commands answer while the bar runs"
        );
        assert!(
            runtime
                .command_search("zq greeting", &now)
                .iter()
                .all(|result| result.item.source != CommandSource::Snippet),
            "a stopped snippet feature offers nothing to run"
        );
    }
    #[test]
    fn applications_that_need_a_terminal_are_offered_and_launched_through_their_desktop_file() {
        let entries = vec![
            application("top.desktop", "Top", true),
            application("editor.desktop", "Editor", false),
        ];

        let items = ApplicationRuntime::application_items(&entries);

        assert_eq!(
            items[0].action,
            CommandAction::OpenApplication { index: 0 },
            "items address the scanned list"
        );

        let mut configuration = ApplicationConfiguration::default();
        configuration
            .set_feature_enabled(COMMAND_BAR_ID, true)
            .expect("feature ID is valid");
        let mut runtime = ApplicationRuntime::new(&configuration, None).expect("runtime builds");
        runtime.start();
        // Entries need desktop files for GIO launching.
        runtime.command_applications = entries;
        let error = runtime
            .launch_command_application(0)
            .expect_err("an entry without a desktop file cannot launch");
        assert!(error.contains("no desktop file"), "{error}");
        assert!(
            runtime
                .launch_command_application(9)
                .expect_err("unknown index")
                .contains("no longer available")
        );
    }
    #[test]
    fn tool_results_follow_feature_and_capture_visibility() {
        let absent = ApplicationRuntime::tool_items_for(ToolAvailability {
            capture_running: false,
            has_capture: false,
            text_running: false,
            qr_running: false,
            color_running: false,
            recording_running: false,
            recording_active: false,
            recording_source: None,
            scratchpad_running: false,
            shelf_running: false,
            keep_awake_running: false,
            keep_awake_active: false,
        });
        assert!(absent.is_empty(), "tools whose features are off are hidden");

        let present = ApplicationRuntime::tool_items_for(ToolAvailability {
            capture_running: true,
            has_capture: true,
            text_running: true,
            qr_running: true,
            color_running: true,
            recording_running: false,
            recording_active: false,
            recording_source: None,
            scratchpad_running: true,
            shelf_running: true,
            keep_awake_running: false,
            keep_awake_active: false,
        });
        let ids: Vec<_> = present.iter().map(|item| item.id.as_str()).collect();
        for id in [
            "kestrel:capture-screenshot",
            "kestrel:edit-last-screenshot",
            "kestrel:capture.text",
            "kestrel:capture.qr",
            "kestrel:capture.color",
            "kestrel:scratchpad",
            "kestrel:shelf-open",
            "kestrel:shelf-page",
            "kestrel:shelf-add-clipboard",
            "kestrel:shelf-clear",
        ] {
            assert!(ids.contains(&id), "missing visible tool {id}");
        }
        assert!(
            present
                .iter()
                .find(|item| item.id == "kestrel:capture.text")
                .is_some_and(|item| item.keywords.iter().any(|keyword| keyword == "ocr")),
            "OCR keyword is attached to the text tool"
        );
        assert!(
            present
                .iter()
                .find(|item| item.id == "kestrel:shelf-clear")
                .is_some_and(|item| item.destructive.is_some()),
            "clearing the shelf asks before removing entries"
        );
        assert!(
            present
                .iter()
                .find(|item| item.id == "kestrel:shelf-open")
                .is_some_and(|item| item.destructive.is_none()),
            "opening the shelf runs immediately"
        );
    }

    #[test]
    fn output_port_results_offer_each_alternative_port() {
        use kestrel_platform::audio::{OutputDevice, OutputKind, OutputPort, PortAvailability};
        use kestrel_services::audio::AudioAvailability;

        let port = |name: &str, availability: PortAvailability| OutputPort {
            name: name.to_string(),
            description: name.to_string(),
            availability,
        };
        let output =
            |id: u32, description: &str, ports: Vec<OutputPort>, active: &str| OutputDevice {
                id,
                name: format!("output-{id}"),
                description: description.to_string(),
                volume_percent: 50,
                muted: false,
                is_default: id == 3,
                card_name: None,
                port_description: None,
                ports,
                active_port: Some(active.to_string()),
                kind: OutputKind::Unknown,
            };
        let snapshot = AudioSnapshot {
            availability: AudioAvailability::Ready,
            outputs: vec![
                output(
                    3,
                    "Built-in Audio",
                    vec![
                        port("speaker", PortAvailability::Available),
                        port("headphones", PortAvailability::Unavailable),
                        port("hdmi", PortAvailability::Available),
                    ],
                    "speaker",
                ),
                output(
                    5,
                    "Optical",
                    vec![
                        port("a", PortAvailability::Unavailable),
                        port("b", PortAvailability::Unavailable),
                    ],
                    "a",
                ),
            ],
            streams: Vec::new(),
            inactive_streams: 0,
            boost_ceiling_percent: 130,
            last_switch: None,
            last_reconcile: None,
            excluded_stream_ids: std::collections::BTreeSet::new(),
        };

        let items = ApplicationRuntime::output_port_items_for(&snapshot);
        let titles = items
            .iter()
            .map(|item| item.title.as_str())
            .collect::<Vec<_>>();

        assert_eq!(
            titles,
            ["Switch to hdmi (Built-in Audio)", "Switch to b (Optical)"],
            "the active port is left out and an unplugged port is skipped while a \
             plugged-in one exists; a fully unplugged card still offers its ports"
        );
        assert_eq!(
            items[0].action,
            CommandAction::SetOutputPort {
                output_id: 3,
                port: "hdmi".to_string(),
            }
        );
    }

    #[test]
    fn edit_last_screenshot_requires_a_capture() {
        let without_capture = ApplicationRuntime::tool_items_for(ToolAvailability {
            capture_running: true,
            has_capture: false,
            text_running: false,
            qr_running: false,
            color_running: false,
            recording_running: false,
            recording_active: false,
            recording_source: None,
            scratchpad_running: false,
            shelf_running: false,
            keep_awake_running: false,
            keep_awake_active: false,
        });
        assert!(
            without_capture
                .iter()
                .all(|item| item.id != "kestrel:edit-last-screenshot")
        );
        let with_capture = ApplicationRuntime::tool_items_for(ToolAvailability {
            capture_running: true,
            has_capture: true,
            text_running: false,
            qr_running: false,
            color_running: false,
            recording_running: false,
            recording_active: false,
            recording_source: None,
            scratchpad_running: false,
            shelf_running: false,
            keep_awake_running: false,
            keep_awake_active: false,
        });
        assert!(
            with_capture
                .iter()
                .any(|item| item.id == "kestrel:edit-last-screenshot")
        );
    }

    #[test]
    fn recording_result_reflects_idle_and_active_state() {
        let idle = ApplicationRuntime::tool_items_for(ToolAvailability {
            capture_running: false,
            has_capture: false,
            text_running: false,
            qr_running: false,
            color_running: false,
            recording_running: true,
            recording_active: false,
            recording_source: Some(kestrel_platform::recording::RecordingSource::Screen),
            scratchpad_running: false,
            shelf_running: false,
            keep_awake_running: false,
            keep_awake_active: false,
        });
        assert_eq!(idle[0].title, "Start recording");
        let active = ApplicationRuntime::tool_items_for(ToolAvailability {
            capture_running: false,
            has_capture: false,
            text_running: false,
            qr_running: false,
            color_running: false,
            recording_running: true,
            recording_active: true,
            recording_source: None,
            scratchpad_running: false,
            shelf_running: false,
            keep_awake_running: false,
            keep_awake_active: false,
        });
        assert_eq!(active[0].title, "Stop recording");
    }

    #[test]
    fn update_commands_appear_only_in_their_phase() {
        use kestrel_services::update_install::InstallPhase;

        let idle = ApplicationRuntime::update_items_for(&InstallPhase::Idle, Some("0.6.0"), true);
        assert_eq!(idle.len(), 1);
        assert_eq!(idle[0].title, "Get update 0.6.0");
        assert_eq!(
            idle[0].action,
            CommandAction::Kestrel("update.get".to_owned())
        );
        assert!(
            idle[0].destructive.is_none(),
            "downloading an update asks nothing"
        );
        assert!(
            ApplicationRuntime::update_items_for(&InstallPhase::Idle, Some("0.6.0"), false)
                .is_empty(),
            "a copy that cannot install itself offers no download"
        );
        assert!(
            ApplicationRuntime::update_items_for(&InstallPhase::Idle, None, true).is_empty(),
            "a download needs an offered version"
        );

        for phase in [
            InstallPhase::Downloading {
                received: 1,
                total: 2,
            },
            InstallPhase::Verifying,
        ] {
            let items = ApplicationRuntime::update_items_for(&phase, None, true);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].title, "Cancel update download");
            assert_eq!(
                items[0].action,
                CommandAction::Kestrel("update.cancel".to_owned())
            );
            assert!(
                items[0].destructive.is_none(),
                "stopping a download asks nothing"
            );
        }

        let ready = ApplicationRuntime::update_items_for(
            &InstallPhase::Ready {
                version: semver::Version::new(0, 6, 0),
            },
            None,
            true,
        );
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].title, "Install update and restart");
        assert_eq!(
            ready[0].action,
            CommandAction::Kestrel("update.install".to_owned())
        );
        let confirmation = ready[0]
            .destructive
            .as_ref()
            .expect("installing and restarting asks first");
        assert_eq!(confirmation.action, "Install update and restart");
        assert!(
            confirmation.effect.contains("restarts Kestrel"),
            "the confirmation names the restart: {}",
            confirmation.effect
        );

        for phase in [
            InstallPhase::Installed {
                version: semver::Version::new(0, 6, 0),
            },
            InstallPhase::Failed("It did not finish.".to_owned()),
        ] {
            assert!(
                ApplicationRuntime::update_items_for(&phase, None, true).is_empty(),
                "a finished or failed step offers no download action"
            );
        }
    }
}
