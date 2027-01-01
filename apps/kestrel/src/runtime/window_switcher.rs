//! Window switcher runtime operations.
//!
//! The switcher shares the runtime's event-driven window provider with the
//! command bar's window results. Titles stay in memory and are never logged.

use super::*;
use kestrel_platform::windows::WindowBackend;
use kestrel_services::window_switcher::{
    SwitcherAvailability, SwitcherCommit, SwitcherDirection, SwitcherMode, SwitcherOptions,
};

/// What a commit did, so the controller knows whether to close the surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSwitcherCommitOutcome {
    /// The provider accepted the activation request and the session ended.
    Activated,
    /// The provider only lists windows; the surface stays open with the reason.
    Unsupported,
    /// The provider rejected the activation or nothing was selected.
    Failed,
}

impl ApplicationRuntime {
    pub fn window_switcher_running(&self) -> bool {
        self.registry.registrations().any(|registration| {
            registration.feature.id == WINDOW_SWITCHER_ID && registration.running
        })
    }

    /// The current switcher state for presentation.
    pub fn window_switcher_view_model(&self) -> WindowSwitcherViewModel {
        let snapshot = self.window_switcher.snapshot();
        let registration = self
            .registry
            .registrations()
            .find(|registration| registration.feature.id == WINDOW_SWITCHER_ID);
        let capability = registration.map(|registration| &registration.capability);
        let backend = capability.and_then(|report| {
            report
                .evidence
                .iter()
                .find(|item| item.key == "window_backend")
                .and_then(|item| WindowBackend::from_evidence_value(&item.value))
        });
        let unavailable =
            capability
                .filter(|_| backend.is_none())
                .map(|report| WindowProviderUnavailable {
                    summary: report.summary.clone(),
                    remediation: report.remediation.clone().unwrap_or_default(),
                });
        let mut model = WindowSwitcherViewModel::from_presentation(WindowSwitcherPresentation {
            snapshot: &snapshot,
            running: self.window_switcher_running(),
            settings: self.window_switcher_settings,
            backend,
            unavailable,
            sandboxed: kestrel_platform::sandbox::flatpak(),
        });
        model.turn_on = registration
            .filter(|registration| !registration.enabled && registration.feature.configurable)
            .map(|_| TurnOnViewModel {
                title: "Window switcher is off".to_owned(),
                feature_id: WINDOW_SWITCHER_ID.to_owned(),
                description: "Turn it on here or in the Feature Hub to switch between open \
                              windows."
                    .to_owned(),
            });
        model
    }

    /// The owned snapshot; kept for runtime tests and callers that need handles.
    pub fn window_switcher_snapshot(
        &self,
    ) -> kestrel_services::window_switcher::WindowSwitcherSnapshot {
        self.window_switcher.snapshot()
    }

    /// Opens the switcher from the current window list, or refreshes an open
    /// one while keeping a valid selection, using the configured default mode.
    pub fn open_window_switcher(&mut self) -> Result<(), String> {
        self.open_window_switcher_in(None)
    }

    /// Opens the switcher in `mode`, or the configured default when `None`.
    pub fn open_window_switcher_in(&mut self, mode: Option<SwitcherMode>) -> Result<(), String> {
        if !self.window_switcher_running() {
            self.window_switcher.cancel();
            self.last_known_windows.clear();
            return Err(
                "the window switcher is not running; enable windows.switcher in the Feature Hub"
                    .to_owned(),
            );
        }
        let backend = match self.window_provider.as_ref() {
            Some(provider) => provider.backend(),
            None => {
                let reason = self
                    .window_provider_unavailable
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "window provider is unavailable".to_owned());
                self.window_switcher.cancel();
                return Err(reason);
            }
        };
        let settings = self.window_switcher_settings;
        let options = SwitcherOptions {
            mode: mode.unwrap_or(settings.mode),
            include_minimized: settings.include_minimized,
            include_fullscreen: settings.include_fullscreen,
        };
        let availability = SwitcherAvailability {
            can_activate: backend.can_activate(),
            can_restore_minimized: backend.can_restore_minimized(),
            workspace_filter_unavailable: filter_unavailable_reason(
                backend,
                backend.supports_workspace_filter(),
                "which workspace a window is on",
            ),
            display_filter_unavailable: filter_unavailable_reason(
                backend,
                backend.supports_display_filter(),
                "which display holds a window",
            ),
        };
        let can_activate = availability.can_activate;
        let known = self.last_known_windows.clone();
        // Show the already-known list before asking the provider again, so a
        // slow or failing refresh never empties the switcher.
        if !known.is_empty() {
            let external = external_windows(&known);
            self.window_switcher
                .open(&external, options, availability.clone());
        }
        let windows = match self
            .window_provider
            .as_mut()
            .map(|provider| provider.windows())
        {
            Some(Ok(windows)) => windows,
            Some(Err(error)) => {
                // The connection is not reused; a capability refresh reconnects.
                self.window_provider = None;
                self.last_known_windows.clear();
                self.window_switcher.reset_provider_history();
                let unavailable = WindowProviderUnavailable {
                    summary: format!("The window list stopped responding: {error}"),
                    remediation: "Refresh capabilities to reconnect.".to_owned(),
                };
                self.window_provider_unavailable = Some(unavailable.clone());
                if !known.is_empty() {
                    let message = unavailable.to_string();
                    self.window_switcher.set_status(Some(message));
                    log::warn!(
                        target: "windows.switcher",
                        "window list refresh failed; keeping the known list open"
                    );
                    return Ok(());
                }
                self.window_switcher.cancel();
                return Err(unavailable.to_string());
            }
            None => {
                self.window_switcher.cancel();
                return Err("window provider is unavailable".to_owned());
            }
        };
        self.last_known_windows = windows.clone();
        self.record_window_focus(&windows);
        let external = external_windows(&windows);
        self.window_switcher.open(&external, options, availability);
        if !can_activate {
            self.window_switcher
                .set_status(Some(format!("{} cannot activate windows", backend.label())));
        }
        log::debug!(
            target: "windows.switcher",
            "opened with {} entries in {:?} mode (activation {})",
            self.window_switcher.snapshot().entries.len(),
            options.mode,
            if can_activate { "supported" } else { "unsupported" }
        );
        Ok(())
    }

    /// Remembers newly reported provider focus sequences for ordering lists.
    pub(super) fn record_window_focus(&mut self, windows: &[WindowInfo]) {
        self.window_switcher.observe_focus(
            windows
                .iter()
                .filter(|window| !is_kestrel_window(window.app_id.as_deref())),
        );
    }

    /// Moves the switcher selection; returns whether it changed.
    pub fn move_window_switcher_selection(&mut self, direction: SwitcherDirection) -> bool {
        if !self.window_switcher_running() {
            self.window_switcher.cancel();
            return false;
        }
        let before = self.window_switcher.selected();
        self.window_switcher.move_selection(direction);
        before != self.window_switcher.selected()
    }

    /// Switches to the selected window, or to a clicked row's window.
    pub fn commit_window_switcher(
        &mut self,
        handle: Option<WindowHandle>,
    ) -> Result<WindowSwitcherCommitOutcome, String> {
        if !self.window_switcher_running() {
            self.window_switcher.cancel();
            return Err(
                "the window switcher is not running; enable windows.switcher in the Feature Hub"
                    .to_owned(),
            );
        }
        if let Some(handle) = handle {
            self.window_switcher.select(handle);
        }
        let backend = self
            .window_provider
            .as_ref()
            .map(|provider| provider.backend());
        let entries = self.window_switcher.snapshot().entries;
        match self.window_switcher.commit() {
            SwitcherCommit::None => {
                self.window_switcher
                    .set_status(Some("No window is selected".to_owned()));
                Ok(WindowSwitcherCommitOutcome::Failed)
            }
            SwitcherCommit::Unsupported { .. } => {
                let label = backend.map_or("This compositor", |backend| backend.label());
                self.window_switcher
                    .set_status(Some(format!("{label} cannot activate windows")));
                Ok(WindowSwitcherCommitOutcome::Unsupported)
            }
            SwitcherCommit::Activate(handle) => {
                let label = backend.map_or("This compositor", |backend| backend.label());
                let app_id = entries
                    .iter()
                    .find(|entry| entry.handle == handle)
                    .and_then(|entry| entry.app_id.clone());
                let result = self
                    .window_provider
                    .as_mut()
                    .map(|provider| provider.activate(handle));
                match result {
                    Some(Ok(())) => {
                        self.window_switcher.record_focus(handle, app_id.as_deref());
                        log::debug!(target: "windows.switcher", "activated the selected window");
                        Ok(WindowSwitcherCommitOutcome::Activated)
                    }
                    Some(Err(error)) => {
                        let message = match error.kind {
                            WindowErrorKind::Unsupported => {
                                format!("{label} cannot activate windows")
                            }
                            _ => error.to_string(),
                        };
                        log::warn!(
                            target: "windows.switcher",
                            "could not activate the selected window"
                        );
                        self.window_switcher.restore_entries(entries, Some(handle));
                        self.window_switcher.set_status(Some(message));
                        Ok(WindowSwitcherCommitOutcome::Failed)
                    }
                    None => {
                        self.window_switcher.restore_entries(entries, Some(handle));
                        self.window_switcher
                            .set_status(Some("window provider is unavailable".to_owned()));
                        Ok(WindowSwitcherCommitOutcome::Failed)
                    }
                }
            }
        }
    }

    /// Closes the switcher without activating a window.
    pub fn cancel_window_switcher(&mut self) {
        if self.window_switcher.is_open() {
            log::debug!(target: "windows.switcher", "closed without switching");
        }
        self.window_switcher.cancel();
    }

    /// Test-only: whether the shared window provider is currently held.
    #[cfg(test)]
    pub(crate) fn window_provider_active(&self) -> bool {
        self.window_provider.is_some()
    }

    /// Test-only: how many windows the in-memory list holds.
    #[cfg(test)]
    pub(crate) fn last_known_windows_count(&self) -> usize {
        self.last_known_windows.len()
    }
}

fn external_windows(windows: &[WindowInfo]) -> Vec<WindowInfo> {
    windows
        .iter()
        .filter(|window| !is_kestrel_window(window.app_id.as_deref()))
        .cloned()
        .collect()
}

fn filter_unavailable_reason(
    backend: WindowBackend,
    supported: bool,
    what: &str,
) -> Option<String> {
    (!supported).then(|| format!("{} does not report {what}", backend.label()))
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    use kestrel_core::{CapabilityReport, CapabilityStatus};
    use kestrel_platform::windows::{
        WindowBackend, WindowError, WindowErrorKind, WindowInfo, WindowProvider,
        WindowProviderUnavailable,
    };

    use super::*;
    use crate::command_line::{CommandGate, CommandLineAction};
    use crate::runtime::probes::window_switcher_capability;
    use crate::runtime::{WINDOW_SWITCHER_ID, WindowAccess};

    type RecordedHandles = Arc<Mutex<Vec<WindowHandle>>>;

    struct FakeProvider {
        backend: WindowBackend,
        windows: Arc<Vec<WindowInfo>>,
        activated: RecordedHandles,
        restored: RecordedHandles,
        fail_windows: Option<Arc<AtomicBool>>,
    }

    impl WindowProvider for FakeProvider {
        fn backend(&self) -> WindowBackend {
            self.backend
        }

        fn windows(&mut self) -> Result<Vec<WindowInfo>, WindowError> {
            if self
                .fail_windows
                .as_ref()
                .is_some_and(|fail| fail.load(Ordering::SeqCst))
            {
                return Err(WindowError {
                    kind: WindowErrorKind::Disconnected,
                    message: "the compositor connection closed".to_owned(),
                });
            }
            Ok(self.windows.as_ref().clone())
        }

        fn active_app_id(&mut self) -> Result<Option<String>, WindowError> {
            Ok(self
                .windows
                .iter()
                .find(|window| window.active)
                .and_then(|window| window.app_id.clone()))
        }

        fn activate(&mut self, window: WindowHandle) -> Result<(), WindowError> {
            self.activated
                .lock()
                .expect("fake activation list")
                .push(window);
            if self
                .windows
                .iter()
                .any(|candidate| candidate.handle == window && candidate.minimized)
            {
                self.restored
                    .lock()
                    .expect("fake restore list")
                    .push(window);
            }
            Ok(())
        }

        fn minimize(&mut self, _window: WindowHandle) -> Result<(), WindowError> {
            Err(WindowError {
                kind: WindowErrorKind::Unsupported,
                message: "minimizing is not tested".to_owned(),
            })
        }
    }

    fn window(handle: u64, title: &str, active: bool) -> WindowInfo {
        WindowInfo {
            handle: WindowHandle(handle),
            title: title.to_owned(),
            app_id: Some(format!("app{handle}")),
            active,
            minimized: false,
            fullscreen: false,
            focus_sequence: None,
        }
    }

    fn enabled_configuration() -> ApplicationConfiguration {
        let mut configuration = ApplicationConfiguration::default();
        configuration
            .set_feature_enabled(WINDOW_SWITCHER_ID, true)
            .expect("window switcher feature ID is valid");
        configuration
    }

    fn runtime_with_provider(
        configuration: &ApplicationConfiguration,
        backend: WindowBackend,
        windows: Vec<WindowInfo>,
    ) -> (ApplicationRuntime, RecordedHandles) {
        let (runtime, activated, _) = runtime_with_provider_parts(configuration, backend, windows);
        (runtime, activated)
    }

    fn runtime_with_failable_provider(
        configuration: &ApplicationConfiguration,
        backend: WindowBackend,
        windows: Vec<WindowInfo>,
    ) -> (ApplicationRuntime, Arc<AtomicBool>) {
        let fail = Arc::new(AtomicBool::new(false));
        let fail_discovery = Arc::clone(&fail);
        let windows = Arc::new(windows);
        let access = WindowAccess {
            probe: Arc::new(move || window_switcher_capability(Ok(backend))),
            discover: Arc::new(move || {
                Ok(Box::new(FakeProvider {
                    backend,
                    windows: Arc::clone(&windows),
                    activated: Arc::new(Mutex::new(Vec::new())),
                    restored: Arc::new(Mutex::new(Vec::new())),
                    fail_windows: Some(Arc::clone(&fail_discovery)),
                }) as Box<dyn WindowProvider>)
            }),
        };
        (
            ApplicationRuntime::new_with_window_access_for_tests(configuration, access)
                .expect("runtime builds"),
            fail,
        )
    }

    fn runtime_with_provider_parts(
        configuration: &ApplicationConfiguration,
        backend: WindowBackend,
        windows: Vec<WindowInfo>,
    ) -> (ApplicationRuntime, RecordedHandles, RecordedHandles) {
        let activated = Arc::new(Mutex::new(Vec::new()));
        let restored = Arc::new(Mutex::new(Vec::new()));
        let windows = Arc::new(windows);
        let discovery_windows = Arc::clone(&windows);
        let discovery_activated = Arc::clone(&activated);
        let discovery_restored = Arc::clone(&restored);
        let access = WindowAccess {
            probe: Arc::new(move || window_switcher_capability(Ok(backend))),
            discover: Arc::new(move || {
                Ok(Box::new(FakeProvider {
                    backend,
                    windows: Arc::clone(&discovery_windows),
                    activated: Arc::clone(&discovery_activated),
                    restored: Arc::clone(&discovery_restored),
                    fail_windows: None,
                }) as Box<dyn WindowProvider>)
            }),
        };
        (
            ApplicationRuntime::new_with_window_access_for_tests(configuration, access)
                .expect("runtime builds"),
            activated,
            restored,
        )
    }

    #[test]
    fn window_switcher_shares_the_window_provider_and_releases_it_when_unused() {
        let configuration = enabled_configuration();
        let (mut runtime, _) = runtime_with_provider(
            &configuration,
            WindowBackend::WlrForeignToplevel,
            vec![window(1, "Editor", true)],
        );
        runtime.start();
        assert!(runtime.window_switcher_running());
        assert!(
            runtime.window_provider.is_some(),
            "the switcher starts the shared window provider"
        );

        let mut disabled = configuration.clone();
        disabled
            .set_feature_enabled(WINDOW_SWITCHER_ID, false)
            .expect("valid ID");
        runtime.apply_configuration(&disabled).expect("applies");
        assert!(
            runtime.window_provider.is_none(),
            "with the command bar off too, the provider is dropped"
        );

        let mut both = disabled.clone();
        both.set_feature_enabled(WINDOW_SWITCHER_ID, true)
            .expect("valid ID");
        both.set_feature_enabled(COMMAND_BAR_ID, true)
            .expect("valid ID");
        both.command_bar.enable_windows = true;
        runtime.apply_configuration(&both).expect("applies");
        assert!(runtime.command_bar_running());
        assert!(runtime.window_switcher_running());
        assert!(runtime.window_provider.is_some());

        let mut bar_only = both.clone();
        bar_only
            .set_feature_enabled(WINDOW_SWITCHER_ID, false)
            .expect("valid ID");
        runtime.apply_configuration(&bar_only).expect("applies");
        assert!(
            runtime.window_provider.is_some(),
            "the command bar's window results keep the provider while the switcher is off"
        );

        let mut neither = bar_only.clone();
        neither
            .set_feature_enabled(COMMAND_BAR_ID, false)
            .expect("valid ID");
        runtime.apply_configuration(&neither).expect("applies");
        assert!(runtime.window_provider.is_none());
    }

    #[test]
    fn the_capability_report_names_the_provider_and_off_feature_guidance() {
        let configuration = enabled_configuration();
        let (runtime, _) = runtime_with_provider(
            &configuration,
            WindowBackend::ExtForeignToplevelList,
            vec![window(1, "Editor", true)],
        );
        let model = runtime.window_switcher_view_model();
        assert_eq!(model.capability.provider, "ext foreign toplevel list");
        let active = model
            .capability
            .rows
            .iter()
            .find(|row| row.label == "Activate")
            .expect("Activate row");
        assert_eq!(active.state, "Unavailable");
        assert_eq!(active.detail, "listing only — activation unavailable");
        assert!(
            model.turn_on.is_none(),
            "an enabled feature offers no turn-on row"
        );

        let off = ApplicationRuntime::new_with_window_access_for_tests(
            &ApplicationConfiguration::default(),
            WindowAccess {
                probe: Arc::new(|| window_switcher_capability(Ok(WindowBackend::CosmicToplevel))),
                discover: Arc::new(|| {
                    Err(WindowProviderUnavailable {
                        summary: "not discovered".to_owned(),
                        remediation: "not discovered".to_owned(),
                    })
                }),
            },
        )
        .expect("runtime builds");
        let model = off.window_switcher_view_model();
        assert!(!model.running);
        assert!(
            model.status.contains("Feature Hub"),
            "off guidance points at the Feature Hub"
        );
        let turn_on = model.turn_on.expect("off feature offers Turn on");
        assert_eq!(turn_on.feature_id, WINDOW_SWITCHER_ID);
        assert_eq!(model.settings.mode, SwitcherMode::Applications);
        assert_eq!(model.capability.provider, "COSMIC toplevel");
    }

    #[test]
    fn losing_focus_cancels_the_switcher_without_activating_a_window() {
        let configuration = enabled_configuration();
        let windows = vec![
            window(1, "Editor", true),
            window(2, "Browser", false),
            window(3, "Terminal", false),
        ];
        let (mut runtime, activated) =
            runtime_with_provider(&configuration, WindowBackend::WlrForeignToplevel, windows);
        runtime.start();
        runtime.open_window_switcher().expect("opens");
        runtime.move_window_switcher_selection(SwitcherDirection::Forward);
        assert!(runtime.window_switcher_snapshot().open);

        // Focus loss closes the surface, whose close request cancels the session.
        runtime.cancel_window_switcher();

        assert!(!runtime.window_switcher_snapshot().open);
        assert!(
            activated.lock().expect("activation list").is_empty(),
            "cancelling on focus loss activates nothing"
        );
        assert_eq!(
            runtime
                .commit_window_switcher(None)
                .expect("a closed session reports no selection"),
            WindowSwitcherCommitOutcome::Failed
        );
        assert!(
            activated.lock().expect("activation list").is_empty(),
            "a late commit after focus loss is a no-op"
        );
    }

    #[test]
    fn disabling_the_switcher_cancels_an_open_session() {
        let configuration = enabled_configuration();
        let (mut runtime, _) = runtime_with_provider(
            &configuration,
            WindowBackend::WlrForeignToplevel,
            vec![window(1, "Editor", true)],
        );
        runtime.start();
        runtime.open_window_switcher().expect("opens");
        assert!(runtime.window_switcher_snapshot().open);
        assert_eq!(
            runtime.last_known_windows_count(),
            1,
            "opening remembers the window list in memory"
        );
        runtime.cancel_window_switcher();
        assert_eq!(
            runtime.last_known_windows_count(),
            1,
            "cancelling keeps the known list while the switcher runs"
        );

        let mut disabled = configuration.clone();
        disabled
            .set_feature_enabled(WINDOW_SWITCHER_ID, false)
            .expect("valid ID");
        runtime.apply_configuration(&disabled).expect("applies");
        assert!(!runtime.window_switcher_snapshot().open);
        assert!(!runtime.window_switcher_running());
        assert_eq!(
            runtime.last_known_windows_count(),
            0,
            "disabling the switcher clears the in-memory window list"
        );
        assert!(
            !runtime.window_provider_active(),
            "disabling the switcher drops the shared window provider"
        );
    }

    #[test]
    fn refreshing_an_open_switcher_uses_the_known_list_when_the_provider_fails() {
        let configuration = enabled_configuration();
        let windows = vec![window(1, "Editor", true), window(2, "Browser", false)];
        let (mut runtime, fail) = runtime_with_failable_provider(
            &configuration,
            WindowBackend::WlrForeignToplevel,
            windows,
        );
        runtime.start();
        runtime.open_window_switcher().expect("opens");
        runtime.move_window_switcher_selection(SwitcherDirection::Forward);
        let selected = runtime.window_switcher_snapshot().selected;
        assert_eq!(selected, Some(WindowHandle(2)));

        fail.store(true, Ordering::SeqCst);
        runtime
            .open_window_switcher()
            .expect("an open switcher keeps its known list when a refresh fails");
        let snapshot = runtime.window_switcher_snapshot();
        assert!(snapshot.open);
        assert_eq!(snapshot.entries.len(), 2, "known entries stay on screen");
        assert_eq!(
            snapshot.selected, selected,
            "the selection survives the failed refresh"
        );
        assert!(
            snapshot
                .status
                .as_deref()
                .is_some_and(|status| status.contains("stopped responding")),
            "{:?}",
            snapshot.status
        );
        assert_eq!(
            runtime.last_known_windows_count(),
            0,
            "a provider disconnect clears the cached list immediately"
        );
        assert!(
            !runtime.window_provider_active(),
            "a provider disconnect drops the shared provider"
        );
        runtime.cancel_window_switcher();
        assert!(!runtime.window_switcher_snapshot().open);
    }

    #[test]
    fn window_titles_never_leak_into_history_diagnostics_config_or_ranking() {
        use kestrel_platform::snippets::SystemClock;

        const CANARY: &str = "CANARY-PRIVATE-TITLE-606";
        let mut configuration = enabled_configuration();
        configuration
            .set_feature_enabled(COMMAND_BAR_ID, true)
            .expect("valid ID");
        configuration.command_bar.enable_windows = true;
        let mut canary = window(1, CANARY, true);
        canary.focus_sequence = Some(1);
        let (mut runtime, _) = runtime_with_provider(
            &configuration,
            WindowBackend::WlrForeignToplevel,
            vec![canary, window(2, "Ordinary", false)],
        );
        runtime.start();
        let directory = tempfile::TempDir::new().expect("temp dir");
        let ranking_path = directory.path().join("command_ranking.toml");
        runtime.command_ranking_path = Some(ranking_path.clone());

        runtime.open_window_switcher().expect("opens");
        runtime.move_window_switcher_selection(SwitcherDirection::Forward);
        assert!(
            runtime
                .window_switcher_snapshot()
                .entries
                .iter()
                .any(|entry| entry.title == CANARY),
            "the switcher itself shows the window title"
        );
        assert!(!runtime.window_switcher.focus_history().is_empty());
        assert!(
            !format!("{:?}", runtime.window_switcher.focus_history()).contains(CANARY),
            "focus history stores identifiers, never titles"
        );

        let now = SystemClock.local_time();
        let results = runtime.command_search(CANARY, &now);
        assert!(
            results
                .iter()
                .any(|result| result.item.title.contains(CANARY)),
            "command bar window results show titles while open"
        );
        runtime
            .record_command_use("window:1")
            .expect("the command ranking records the window id");
        assert!(
            !format!("{:?}", runtime.command_ranking()).contains(CANARY),
            "learned ranking stores only command identifiers"
        );
        assert!(
            runtime
                .command_ranking()
                .entries()
                .iter()
                .all(|(id, _)| !id.contains(CANARY))
        );
        let saved_ranking =
            std::fs::read_to_string(&ranking_path).expect("the saved ranking is readable");
        assert!(!saved_ranking.contains(CANARY));

        let diagnostics = runtime.diagnostics_state();
        assert!(
            !diagnostics.contains(CANARY),
            "diagnostics describe features and counters, not window titles"
        );

        let exported = crate::config::export_string(&configuration).expect("configuration exports");
        assert!(!exported.contains(CANARY));
        let config_path = directory.path().join("kestrel/config.toml");
        crate::config::save(&config_path, &configuration).expect("configuration saves");
        let saved_config = std::fs::read_to_string(&config_path).expect("configuration readable");
        assert!(!saved_config.contains(CANARY));
    }

    #[test]
    fn committing_activates_the_selected_window_once_and_closes() {
        let configuration = enabled_configuration();
        let windows = vec![
            window(1, "Editor", true),
            window(2, "Browser", false),
            window(3, "Terminal", false),
        ];
        let (mut runtime, activated) =
            runtime_with_provider(&configuration, WindowBackend::WlrForeignToplevel, windows);
        runtime.start();
        runtime.open_window_switcher().expect("opens");
        assert_eq!(
            runtime.window_switcher_snapshot().selected,
            Some(WindowHandle(1)),
            "the active window is selected first"
        );

        runtime.move_window_switcher_selection(SwitcherDirection::Backward);
        assert_eq!(
            runtime.window_switcher_snapshot().selected,
            Some(WindowHandle(3)),
            "moving backward wraps"
        );
        runtime.move_window_switcher_selection(SwitcherDirection::Forward);
        runtime.move_window_switcher_selection(SwitcherDirection::Forward);
        assert_eq!(
            runtime.window_switcher_snapshot().selected,
            Some(WindowHandle(2))
        );

        let outcome = runtime
            .commit_window_switcher(None)
            .expect("commit succeeds");
        assert_eq!(outcome, WindowSwitcherCommitOutcome::Activated);
        assert_eq!(
            activated.lock().expect("activation list").as_slice(),
            [WindowHandle(2)]
        );
        assert!(!runtime.window_switcher_snapshot().open);

        let outcome = runtime
            .commit_window_switcher(None)
            .expect("a closed session reports no selection");
        assert_eq!(outcome, WindowSwitcherCommitOutcome::Failed);
        assert_eq!(
            activated.lock().expect("activation list").len(),
            1,
            "a second commit adds no activation"
        );

        runtime.open_window_switcher().expect("reopens");
        let outcome = runtime
            .commit_window_switcher(Some(WindowHandle(3)))
            .expect("row commit succeeds");
        assert_eq!(outcome, WindowSwitcherCommitOutcome::Activated);
        assert_eq!(
            activated.lock().expect("activation list").as_slice(),
            [WindowHandle(2), WindowHandle(3)]
        );
    }

    #[test]
    fn choosing_the_active_window_returns_to_it_cleanly() {
        let configuration = enabled_configuration();
        let windows = vec![window(1, "Editor", true), window(2, "Browser", false)];
        let (mut runtime, activated) =
            runtime_with_provider(&configuration, WindowBackend::WlrForeignToplevel, windows);
        runtime.start();
        runtime.open_window_switcher().expect("opens");
        assert_eq!(
            runtime
                .commit_window_switcher(None)
                .expect("commit succeeds"),
            WindowSwitcherCommitOutcome::Activated
        );
        assert_eq!(
            activated.lock().expect("activation list").as_slice(),
            [WindowHandle(1)]
        );
        assert!(!runtime.window_switcher_snapshot().open);
    }

    #[test]
    fn a_listing_only_provider_reports_unsupported_without_activating() {
        let configuration = enabled_configuration();
        let (mut runtime, activated) = runtime_with_provider(
            &configuration,
            WindowBackend::ExtForeignToplevelList,
            vec![window(1, "Editor", false), window(2, "Browser", false)],
        );
        runtime.start();
        assert!(
            runtime.window_switcher_running(),
            "a limited capability still enables the switcher"
        );
        runtime.open_window_switcher().expect("listing opens");
        let snapshot = runtime.window_switcher_snapshot();
        assert_eq!(snapshot.entries.len(), 2);
        assert!(!snapshot.can_activate);
        assert!(!snapshot.can_restore_minimized);
        assert!(
            snapshot
                .workspace_filter_unavailable
                .as_deref()
                .is_some_and(|reason| {
                    reason.contains("ext foreign toplevel list") && reason.contains("workspace")
                }),
            "{:?}",
            snapshot.workspace_filter_unavailable
        );
        assert!(
            snapshot
                .display_filter_unavailable
                .as_deref()
                .is_some_and(|reason| {
                    reason.contains("ext foreign toplevel list") && reason.contains("display")
                }),
            "{:?}",
            snapshot.display_filter_unavailable
        );
        assert!(snapshot.selected.is_some());

        let outcome = runtime
            .commit_window_switcher(None)
            .expect("commit reports unsupported");
        assert_eq!(outcome, WindowSwitcherCommitOutcome::Unsupported);
        assert!(activated.lock().expect("activation list").is_empty());
        let snapshot = runtime.window_switcher_snapshot();
        assert!(
            snapshot.open,
            "the listing stays open for another selection"
        );
        assert!(
            snapshot
                .status
                .as_deref()
                .is_some_and(|status| status.contains("cannot activate windows")),
            "{:?}",
            snapshot.status
        );
        assert!(
            runtime
                .window_switcher_view_model()
                .status
                .contains("cannot activate windows")
        );
    }

    #[test]
    fn an_unavailable_probe_matches_the_command_bar_provider_reason() {
        let mut configuration = ApplicationConfiguration::default();
        configuration
            .set_feature_enabled(WINDOW_SWITCHER_ID, true)
            .expect("valid ID");
        let unavailable = WindowProviderUnavailable {
            summary: "No supported Wayland window-list global observed.".to_owned(),
            remediation: "GNOME Shell exposes no window list to ordinary applications.".to_owned(),
        };
        let report = window_switcher_capability(Err(unavailable.clone()));
        assert_eq!(report.summary, unavailable.summary);
        assert_eq!(
            report.remediation.as_deref(),
            Some(unavailable.remediation.as_str())
        );
        assert!(matches!(
            report.status,
            CapabilityStatus::Unsupported { .. }
        ));

        let probe_report = report.clone();
        let discovery_error = unavailable.clone();
        let access = WindowAccess {
            probe: Arc::new(move || probe_report.clone()),
            discover: Arc::new(move || Err(discovery_error.clone())),
        };
        let mut runtime =
            ApplicationRuntime::new_with_window_access_for_tests(&configuration, access)
                .expect("runtime builds");
        runtime.start();
        assert!(!runtime.window_switcher_running());
        assert_eq!(
            runtime.command_gate(CommandLineAction::OpenWindowSwitcher),
            Some(CommandGate::Unavailable {
                feature: "Window switcher (windows.switcher)".to_owned(),
                summary: unavailable.summary.clone(),
                remediation: Some(unavailable.remediation.clone()),
            })
        );
        assert_eq!(
            runtime
                .open_window_switcher()
                .expect_err("unavailable feature cannot open"),
            "the window switcher is not running; enable windows.switcher in the Feature Hub"
        );
    }

    #[test]
    fn a_failed_provider_discovery_returns_the_command_bar_reason() {
        let configuration = enabled_configuration();
        let unavailable = WindowProviderUnavailable {
            summary: "The compositor connection failed.".to_owned(),
            remediation: "Refresh capabilities to reconnect.".to_owned(),
        };
        let discovery_error = unavailable.clone();
        let access = WindowAccess {
            probe: Arc::new(move || {
                CapabilityReport::new(
                    WINDOW_SWITCHER_ID,
                    CapabilityStatus::Supported,
                    "The window backend can list and activate windows.",
                )
            }),
            discover: Arc::new(move || Err(discovery_error.clone())),
        };
        let mut runtime =
            ApplicationRuntime::new_with_window_access_for_tests(&configuration, access)
                .expect("runtime builds");
        runtime.start();
        assert!(runtime.window_switcher_running());
        assert_eq!(
            runtime
                .open_window_switcher()
                .expect_err("discovery failure is reported"),
            unavailable.to_string()
        );
        assert!(
            !runtime.window_switcher_snapshot().open,
            "a failed open leaves no session behind"
        );
        assert!(
            runtime.window_switcher_snapshot().entries.is_empty(),
            "a failed open keeps no stale window list"
        );
    }

    #[test]
    fn applications_and_all_windows_modes_share_recency_ordering() {
        let configuration = enabled_configuration();
        let windows = [
            window(1, "Editor", true),
            window(2, "Settings", false),
            window(3, "Todo", false),
        ];
        let mut editor = windows[1].clone();
        editor.app_id = Some("app1".to_owned());
        let mut notes = windows[2].clone();
        notes.app_id = Some("notes".to_owned());
        let (mut runtime, _) = runtime_with_provider(
            &configuration,
            WindowBackend::WlrForeignToplevel,
            vec![windows[0].clone(), editor, notes],
        );
        runtime.start();

        runtime
            .open_window_switcher()
            .expect("opens in configured mode");
        let snapshot = runtime.window_switcher_snapshot();
        assert_eq!(snapshot.mode, SwitcherMode::Applications);
        assert_eq!(snapshot.entries.len(), 2, "one entry per application");
        assert_eq!(snapshot.entries[0].handle, WindowHandle(1));
        assert_eq!(
            snapshot.entries[0].window_count, 2,
            "the applications entry counts its open windows"
        );
        assert_eq!(snapshot.entries[1].handle, WindowHandle(3));

        runtime
            .open_window_switcher_in(Some(SwitcherMode::AllWindows))
            .expect("opens in all-windows mode");
        let snapshot = runtime.window_switcher_snapshot();
        assert_eq!(snapshot.mode, SwitcherMode::AllWindows);
        assert_eq!(
            snapshot
                .entries
                .iter()
                .map(|entry| entry.handle.0)
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert!(snapshot.entries.iter().all(|entry| entry.window_count == 1));

        let mut configured = configuration.clone();
        configured.window_switcher.mode = SwitcherMode::AllWindows;
        runtime
            .apply_configuration(&configured)
            .expect("applies configuration");
        runtime
            .open_window_switcher()
            .expect("uses the configured default mode");
        assert_eq!(
            runtime.window_switcher_snapshot().mode,
            SwitcherMode::AllWindows
        );
        assert_eq!(runtime.window_switcher_snapshot().entries.len(), 3);

        runtime
            .open_window_switcher_in(Some(SwitcherMode::Applications))
            .expect("the command override wins");
        assert_eq!(
            runtime.window_switcher_snapshot().mode,
            SwitcherMode::Applications
        );
        assert_eq!(runtime.window_switcher_snapshot().entries.len(), 2);
    }

    #[test]
    fn minimized_windows_are_marked_restored_and_filtered_by_option() {
        let configuration = enabled_configuration();
        let mut minimized = window(2, "Hidden", false);
        minimized.minimized = true;
        let mut fullscreen = window(3, "Game", false);
        fullscreen.fullscreen = true;
        let windows = vec![window(1, "Main", true), minimized, fullscreen];
        let (mut runtime, _, restored) =
            runtime_with_provider_parts(&configuration, WindowBackend::WlrForeignToplevel, windows);
        runtime.start();
        runtime
            .open_window_switcher_in(Some(SwitcherMode::AllWindows))
            .expect("opens");
        let snapshot = runtime.window_switcher_snapshot();
        let hidden = snapshot
            .entries
            .iter()
            .find(|entry| entry.handle == WindowHandle(2))
            .expect("minimized window stays listed");
        assert!(hidden.minimized);
        let game = snapshot
            .entries
            .iter()
            .find(|entry| entry.handle == WindowHandle(3))
            .expect("fullscreen window stays listed");
        assert!(game.fullscreen);
        assert_eq!(game.title, "Game");
        assert!(snapshot.workspace_filter_unavailable.is_some());
        assert!(snapshot.display_filter_unavailable.is_some());
        assert!(snapshot.can_restore_minimized);

        let outcome = runtime
            .commit_window_switcher(Some(WindowHandle(2)))
            .expect("commit succeeds");
        assert_eq!(outcome, WindowSwitcherCommitOutcome::Activated);
        assert_eq!(
            restored.lock().expect("restore list").as_slice(),
            [WindowHandle(2)],
            "choosing a minimized window restores it before raising"
        );

        let mut filtered = configuration.clone();
        filtered.window_switcher.mode = SwitcherMode::AllWindows;
        filtered.window_switcher.include_minimized = false;
        filtered.window_switcher.include_fullscreen = false;
        runtime
            .apply_configuration(&filtered)
            .expect("applies configuration");
        runtime.open_window_switcher().expect("opens");
        let snapshot = runtime.window_switcher_snapshot();
        assert_eq!(
            snapshot
                .entries
                .iter()
                .map(|entry| entry.handle.0)
                .collect::<Vec<_>>(),
            [1],
            "excluded minimized and fullscreen windows are omitted"
        );
        assert_eq!(snapshot.options.mode, SwitcherMode::AllWindows);
        assert!(!snapshot.options.include_minimized);
        assert!(!snapshot.options.include_fullscreen);
    }
}
