//! Window switcher runtime operations.
//!
//! The switcher shares the runtime's event-driven window provider with the
//! command bar's window results. Titles stay in memory and are never logged.

use super::*;
use kestrel_services::window_switcher::{SwitcherCommit, SwitcherDirection};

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
        WindowSwitcherViewModel::from_presentation(WindowSwitcherPresentation {
            snapshot: &snapshot,
            running: self.window_switcher_running(),
        })
    }

    /// The owned snapshot; kept for runtime tests and callers that need handles.
    pub fn window_switcher_snapshot(
        &self,
    ) -> kestrel_services::window_switcher::WindowSwitcherSnapshot {
        self.window_switcher.snapshot()
    }

    /// Opens the switcher from the current window list, or refreshes an open
    /// one while keeping a valid selection.
    pub fn open_window_switcher(&mut self) -> Result<(), String> {
        if !self.window_switcher_running() {
            self.window_switcher.cancel();
            return Err(
                "the window switcher is not running; enable windows.switcher in the Feature Hub"
                    .to_owned(),
            );
        }
        let (backend, windows) = match self.window_provider.as_mut() {
            Some(provider) => (provider.backend(), provider.windows()),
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
        let windows = match windows {
            Ok(windows) => windows,
            Err(error) => {
                // The connection is not reused; a capability refresh reconnects.
                self.window_provider = None;
                let unavailable = WindowProviderUnavailable {
                    summary: format!("The window list stopped responding: {error}"),
                    remediation: "Refresh capabilities to reconnect.".to_owned(),
                };
                self.window_switcher.cancel();
                self.window_provider_unavailable = Some(unavailable.clone());
                return Err(unavailable.to_string());
            }
        };
        let entries = windows
            .into_iter()
            .filter(|window| !is_kestrel_window(window.app_id.as_deref()))
            .map(WindowSwitcherEntry::from)
            .collect::<Vec<_>>();
        let can_activate = backend.can_activate();
        self.window_switcher.open(entries, can_activate);
        if !can_activate {
            self.window_switcher
                .set_status(Some(format!("{} cannot activate windows", backend.label())));
        }
        log::debug!(
            target: "windows.switcher",
            "opened with {} windows (activation {})",
            self.window_switcher.snapshot().entries.len(),
            if can_activate { "supported" } else { "unsupported" }
        );
        Ok(())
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
        let can_activate = self.window_switcher.snapshot().can_activate;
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
                let result = self
                    .window_provider
                    .as_mut()
                    .map(|provider| provider.activate(handle));
                match result {
                    Some(Ok(())) => {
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
                        self.window_switcher.open(entries, can_activate);
                        self.window_switcher.select(handle);
                        self.window_switcher.set_status(Some(message));
                        Ok(WindowSwitcherCommitOutcome::Failed)
                    }
                    None => {
                        self.window_switcher.open(entries, can_activate);
                        self.window_switcher.select(handle);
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
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use kestrel_core::{CapabilityReport, CapabilityStatus};
    use kestrel_platform::windows::{
        WindowBackend, WindowError, WindowErrorKind, WindowInfo, WindowProvider,
        WindowProviderUnavailable,
    };

    use super::*;
    use crate::command_line::{CommandGate, CommandLineAction};
    use crate::runtime::probes::window_switcher_capability;
    use crate::runtime::{WINDOW_SWITCHER_ID, WindowAccess};

    struct FakeProvider {
        backend: WindowBackend,
        windows: Arc<Vec<WindowInfo>>,
        activated: Arc<Mutex<Vec<WindowHandle>>>,
    }

    impl WindowProvider for FakeProvider {
        fn backend(&self) -> WindowBackend {
            self.backend
        }

        fn windows(&mut self) -> Result<Vec<WindowInfo>, WindowError> {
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
            app_id: Some("app".to_owned()),
            active,
            minimized: false,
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
    ) -> (ApplicationRuntime, Arc<Mutex<Vec<WindowHandle>>>) {
        let activated = Arc::new(Mutex::new(Vec::new()));
        let windows = Arc::new(windows);
        let discovery_windows = Arc::clone(&windows);
        let discovery_activated = Arc::clone(&activated);
        let access = WindowAccess {
            probe: Arc::new(move || window_switcher_capability(Ok(backend))),
            discover: Arc::new(move || {
                Ok(Box::new(FakeProvider {
                    backend,
                    windows: Arc::clone(&discovery_windows),
                    activated: Arc::clone(&discovery_activated),
                }) as Box<dyn WindowProvider>)
            }),
        };
        (
            ApplicationRuntime::new_with_window_access_for_tests(configuration, access)
                .expect("runtime builds"),
            activated,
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

        let mut disabled = configuration.clone();
        disabled
            .set_feature_enabled(WINDOW_SWITCHER_ID, false)
            .expect("valid ID");
        runtime.apply_configuration(&disabled).expect("applies");
        assert!(!runtime.window_switcher_snapshot().open);
        assert!(!runtime.window_switcher_running());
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
}
