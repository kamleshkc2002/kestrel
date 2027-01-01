//! Window switcher: presentation state.

use kestrel_core::WindowSwitcherSettings;
use kestrel_platform::sandbox::SandboxReason;
use kestrel_platform::windows::{WindowBackend, WindowHandle, WindowProviderUnavailable};
use kestrel_services::window_switcher::{WindowSwitcherEntry, WindowSwitcherSnapshot};

use super::TurnOnViewModel;

/// Inputs for the window switcher view.
pub(crate) struct WindowSwitcherPresentation<'a> {
    pub snapshot: &'a WindowSwitcherSnapshot,
    pub running: bool,
    pub settings: WindowSwitcherSettings,
    /// The active window provider, when the desktop exposes a window list.
    pub backend: Option<WindowBackend>,
    /// Why no window list is available, when the desktop exposes none.
    pub unavailable: Option<WindowProviderUnavailable>,
    pub sandboxed: bool,
}

pub const SWITCHER_HINT: &str =
    "Tab or Down selects · Shift+Tab or Up goes back · Return switches · Escape closes";
const LISTING_ONLY_HINT: &str =
    "Listing only: this compositor cannot activate windows · Escape closes";
const EMPTY_HINT: &str = "No windows to switch between · Escape closes";
/// How the floating switcher takes keys without a global grab.
pub const KEYBOARD_MODEL: &str = "Cycling works while the switcher holds focus, Return or \
    a click commits, Escape or losing focus cancels so a missed key release never leaves it \
    open. Your desktop's own switcher keeps Alt+Tab and Super+Tab; bind a free shortcut on \
    the Shortcuts page or with Copy command.";
const NO_WINDOW_LIST: &str = "no window list exposed";
const LISTING_ONLY: &str = "listing only — activation unavailable";

/// One capability the window switcher reports on Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowSwitcherCapabilityRowViewModel {
    pub label: &'static str,
    /// `Supported`, `Unavailable`, or `Not yet available`.
    pub state: &'static str,
    pub detail: String,
}

/// The active window provider and what it can do, for Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowSwitcherCapabilityViewModel {
    pub provider: String,
    pub rows: Vec<WindowSwitcherCapabilityRowViewModel>,
    pub keyboard_model: &'static str,
    /// The Flatpak sandbox limit, named when the build runs in Flatpak.
    pub flatpak_note: Option<String>,
}

impl Default for WindowSwitcherCapabilityViewModel {
    fn default() -> Self {
        Self::from_provider(None, None, false)
    }
}

impl WindowSwitcherCapabilityViewModel {
    pub(crate) fn from_provider(
        backend: Option<WindowBackend>,
        unavailable: Option<&WindowProviderUnavailable>,
        sandboxed: bool,
    ) -> Self {
        let provider = match backend {
            Some(backend) => backend.label().to_owned(),
            None => "None — no window list exposed".to_owned(),
        };
        let no_window_list = || {
            let mut detail = format!("This desktop has {NO_WINDOW_LIST}");
            if let Some(unavailable) = unavailable {
                let summary = unavailable.summary.trim();
                let remediation = unavailable.remediation.trim();
                if !summary.is_empty() {
                    detail.push_str(&format!(": {summary}"));
                }
                if !remediation.is_empty() {
                    detail.push(' ');
                    detail.push_str(remediation);
                } else if summary.is_empty() {
                    detail.push('.');
                }
            } else {
                detail.push('.');
            }
            if !detail.contains("GNOME") {
                detail.push_str(
                    " GNOME Shell exposes no window list to ordinary applications; use a \
                     compositor with a window-list protocol or an X11 session.",
                );
            }
            detail
        };
        let row = |label: &'static str, state: &'static str, detail: String| {
            WindowSwitcherCapabilityRowViewModel {
                label,
                state,
                detail,
            }
        };
        let listed = match backend {
            Some(backend) => row(
                "List windows",
                "Supported",
                format!("{} lists open windows.", backend.label()),
            ),
            None => row("List windows", "Unavailable", no_window_list()),
        };
        let titles = match backend {
            Some(backend) => row(
                "Window titles",
                "Supported",
                format!("{} reports each open window's title.", backend.label()),
            ),
            None => row("Window titles", "Unavailable", no_window_list()),
        };
        let activate = match backend {
            Some(backend) if backend.can_activate() => row(
                "Activate",
                "Supported",
                format!("{} brings the selected window forward.", backend.label()),
            ),
            Some(_) => row("Activate", "Unavailable", LISTING_ONLY.to_owned()),
            None => row("Activate", "Unavailable", no_window_list()),
        };
        let minimize = match backend {
            Some(backend) if backend.can_minimize() => row(
                "Minimize",
                "Supported",
                format!("{} can minimize a window.", backend.label()),
            ),
            Some(_) => row("Minimize", "Unavailable", LISTING_ONLY.to_owned()),
            None => row("Minimize", "Unavailable", no_window_list()),
        };
        let restore = match backend {
            Some(backend) if backend.can_restore_minimized() => row(
                "Restore minimized",
                "Supported",
                "Choosing a minimized window restores it before raising it.".to_owned(),
            ),
            Some(_) => row("Restore minimized", "Unavailable", LISTING_ONLY.to_owned()),
            None => row("Restore minimized", "Unavailable", no_window_list()),
        };
        let rows = vec![
            listed,
            titles,
            activate,
            minimize,
            restore,
            row(
                "Close",
                "Not yet available",
                "Closing windows from the switcher is not yet available in this release."
                    .to_owned(),
            ),
            row(
                "Previews",
                "Not yet available",
                "Window previews are not yet available in this release.".to_owned(),
            ),
            row(
                "Workspace and display filters",
                "Not yet available",
                "Workspace and display filters are not yet available in this release; no window \
                 provider reports which workspace holds a window or which display shows it."
                    .to_owned(),
            ),
        ];
        let flatpak_note =
            sandboxed.then(|| format!("Flatpak: {}.", SandboxReason::CommandSources.reason()));
        Self {
            provider,
            rows,
            keyboard_model: KEYBOARD_MODEL,
            flatpak_note,
        }
    }
}

/// One row of the window switcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowSwitcherEntryViewModel {
    pub handle: WindowHandle,
    pub app_label: String,
    pub title: String,
    /// The window title with visible count, active, minimized, and fullscreen markers.
    pub detail: String,
    pub active: bool,
    pub minimized: bool,
    pub fullscreen: bool,
    /// How many open windows the application entry represents, at least one.
    pub window_count: usize,
    /// One-based position in the switcher list.
    pub position: usize,
    /// How many entries the switcher list currently holds.
    pub total: usize,
    /// Whether this entry is the current selection.
    pub selected: bool,
    /// Screen-reader label naming the application, window, state, and position.
    pub accessible_label: String,
}

/// The floating switcher's owned state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowSwitcherViewModel {
    pub open: bool,
    pub running: bool,
    pub entries: Vec<WindowSwitcherEntryViewModel>,
    pub selected: Option<WindowHandle>,
    pub can_activate: bool,
    pub status: String,
    /// The configured default mode and filters shown in Settings.
    pub settings: WindowSwitcherSettings,
    /// Whether the switcher skips its highlight and scroll animations.
    pub reduce_motion: bool,
    /// The active provider and what the switcher can do with it.
    pub capability: WindowSwitcherCapabilityViewModel,
    /// How to turn the feature on while it is off.
    pub turn_on: Option<TurnOnViewModel>,
}

impl Default for WindowSwitcherViewModel {
    fn default() -> Self {
        Self {
            open: false,
            running: false,
            entries: Vec::new(),
            selected: None,
            can_activate: false,
            status:
                "The window switcher is not running. Enable windows.switcher in the Feature Hub."
                    .to_owned(),
            settings: WindowSwitcherSettings::default(),
            reduce_motion: false,
            capability: WindowSwitcherCapabilityViewModel::default(),
            turn_on: None,
        }
    }
}

impl WindowSwitcherViewModel {
    pub(crate) fn from_presentation(presentation: WindowSwitcherPresentation<'_>) -> Self {
        let snapshot = presentation.snapshot;
        let total = snapshot.entries.len();
        let entries = snapshot
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                window_switcher_entry(
                    entry,
                    index + 1,
                    total,
                    snapshot.selected == Some(entry.handle),
                )
            })
            .collect::<Vec<_>>();
        let status = if !presentation.running {
            "The window switcher is not running. Enable windows.switcher in the Feature Hub."
                .to_owned()
        } else if let Some(status) = &snapshot.status {
            status.clone()
        } else if entries.is_empty() {
            EMPTY_HINT.to_owned()
        } else if !snapshot.can_activate {
            LISTING_ONLY_HINT.to_owned()
        } else {
            SWITCHER_HINT.to_owned()
        };
        Self {
            open: snapshot.open,
            running: presentation.running,
            entries,
            selected: snapshot.selected,
            can_activate: snapshot.can_activate,
            status,
            settings: presentation.settings,
            reduce_motion: presentation.settings.reduce_motion,
            capability: WindowSwitcherCapabilityViewModel::from_provider(
                presentation.backend,
                presentation.unavailable.as_ref(),
                presentation.sandboxed,
            ),
            turn_on: None,
        }
    }
}

fn window_switcher_entry(
    entry: &WindowSwitcherEntry,
    position: usize,
    total: usize,
    selected: bool,
) -> WindowSwitcherEntryViewModel {
    let app_label = entry
        .app_id
        .clone()
        .filter(|app_id| !app_id.trim().is_empty())
        .unwrap_or_else(|| "Unknown app".to_owned());
    let title = if entry.title.trim().is_empty() {
        "Untitled window".to_owned()
    } else {
        entry.title.clone()
    };
    let mut detail = title.clone();
    let mut accessible = format!("{app_label}: {title}");
    if entry.window_count > 1 {
        detail.push_str(&format!(" · {} windows", entry.window_count));
        accessible.push_str(&format!(", {} windows", entry.window_count));
    }
    if entry.active {
        detail.push_str(" · Active");
        accessible.push_str(", active");
    }
    if entry.minimized {
        detail.push_str(" · Minimized");
        accessible.push_str(", minimized");
    }
    if entry.fullscreen {
        detail.push_str(" · Fullscreen");
        accessible.push_str(", fullscreen");
    }
    if selected {
        accessible.push_str(", selected");
    }
    accessible.push_str(&format!(", {position} of {total}"));
    WindowSwitcherEntryViewModel {
        handle: entry.handle,
        app_label,
        title,
        detail,
        active: entry.active,
        minimized: entry.minimized,
        fullscreen: entry.fullscreen,
        window_count: entry.window_count,
        position,
        total,
        selected,
        accessible_label: accessible,
    }
}

#[cfg(test)]
mod tests {
    use kestrel_core::{SwitcherMode, WindowSwitcherSettings};
    use kestrel_platform::windows::{WindowBackend, WindowHandle, WindowProviderUnavailable};
    use kestrel_services::window_switcher::{WindowSwitcherEntry, WindowSwitcherSnapshot};

    use super::{
        EMPTY_HINT, KEYBOARD_MODEL, LISTING_ONLY_HINT, SWITCHER_HINT,
        WindowSwitcherCapabilityViewModel, WindowSwitcherPresentation, WindowSwitcherViewModel,
    };

    fn presentation<'a>(
        snapshot: &'a WindowSwitcherSnapshot,
        running: bool,
    ) -> WindowSwitcherPresentation<'a> {
        WindowSwitcherPresentation {
            snapshot,
            running,
            settings: WindowSwitcherSettings::default(),
            backend: Some(WindowBackend::CosmicToplevel),
            unavailable: None,
            sandboxed: false,
        }
    }

    fn entry(handle: u64, title: &str, app_id: Option<&str>, active: bool) -> WindowSwitcherEntry {
        WindowSwitcherEntry {
            handle: WindowHandle(handle),
            title: title.to_owned(),
            app_id: app_id.map(str::to_owned),
            active,
            minimized: false,
            fullscreen: false,
            window_count: 1,
        }
    }

    #[test]
    fn rows_name_the_application_and_window_for_screen_readers() {
        let snapshot = WindowSwitcherSnapshot {
            open: true,
            entries: vec![
                entry(1, "notes.txt", Some("kitty"), true),
                entry(2, "", None, false),
            ],
            selected: Some(WindowHandle(1)),
            can_activate: true,
            status: None,
            ..Default::default()
        };
        let model = WindowSwitcherViewModel::from_presentation(presentation(&snapshot, true));
        assert_eq!(model.status, SWITCHER_HINT);
        assert_eq!(model.entries[0].app_label, "kitty");
        assert_eq!(model.entries[0].detail, "notes.txt · Active");
        assert_eq!(
            model.entries[0].accessible_label,
            "kitty: notes.txt, active, selected, 1 of 2"
        );
        assert_eq!(model.entries[1].app_label, "Unknown app");
        assert_eq!(model.entries[1].title, "Untitled window");
        assert_eq!(
            model.entries[1].accessible_label,
            "Unknown app: Untitled window, 2 of 2"
        );
        assert_eq!((model.entries[0].position, model.entries[0].total), (1, 2));
        assert_eq!((model.entries[1].position, model.entries[1].total), (2, 2));
        assert!(model.entries[0].selected);
        assert!(!model.entries[1].selected);
    }

    #[test]
    fn status_explains_listing_only_empty_and_stopped_states() {
        let mut snapshot = WindowSwitcherSnapshot {
            open: true,
            entries: vec![entry(1, "Editor", Some("app"), false)],
            selected: Some(WindowHandle(1)),
            can_activate: false,
            status: None,
            ..Default::default()
        };
        let model = WindowSwitcherViewModel::from_presentation(presentation(&snapshot, true));
        assert_eq!(model.status, LISTING_ONLY_HINT);

        snapshot.status = Some("ext foreign toplevel list cannot activate windows".to_owned());
        let model = WindowSwitcherViewModel::from_presentation(presentation(&snapshot, true));
        assert_eq!(
            model.status,
            "ext foreign toplevel list cannot activate windows"
        );

        snapshot.entries.clear();
        snapshot.status = None;
        snapshot.can_activate = true;
        let model = WindowSwitcherViewModel::from_presentation(presentation(&snapshot, true));
        assert_eq!(model.status, EMPTY_HINT);

        let stopped = WindowSwitcherViewModel::from_presentation(presentation(&snapshot, false));
        assert!(stopped.status.contains("not running"));
    }

    #[test]
    fn grouped_windows_and_fullscreen_minimized_states_show_text_badges() {
        let mut grouped = entry(1, "Design Notes", Some("editor"), true);
        grouped.window_count = 3;
        grouped.minimized = true;
        grouped.fullscreen = true;
        let snapshot = WindowSwitcherSnapshot {
            open: true,
            entries: vec![grouped],
            selected: Some(WindowHandle(1)),
            can_activate: true,
            status: None,
            ..Default::default()
        };
        let model = WindowSwitcherViewModel::from_presentation(presentation(&snapshot, true));
        let row = &model.entries[0];
        assert_eq!(
            row.detail,
            "Design Notes · 3 windows · Active · Minimized · Fullscreen"
        );
        assert_eq!(
            row.accessible_label,
            "editor: Design Notes, 3 windows, active, minimized, fullscreen, selected, 1 of 1"
        );
        assert_eq!(row.window_count, 3);
        assert!(row.minimized && row.fullscreen);
        assert!(row.selected);
    }

    #[test]
    fn entries_name_their_position_and_selection_state() {
        let snapshot = WindowSwitcherSnapshot {
            open: true,
            entries: vec![
                entry(1, "Design Notes", Some("org.example.Notes"), true),
                entry(2, "Kestrel Docs", Some("org.example.Browser"), false),
                entry(3, "Terminal", Some("org.example.Terminal"), false),
                entry(4, "Chat", Some("org.example.Chat"), false),
            ],
            selected: Some(WindowHandle(1)),
            can_activate: true,
            status: None,
            ..Default::default()
        };
        let model = WindowSwitcherViewModel::from_presentation(presentation(&snapshot, true));
        assert_eq!(
            model.entries[0].accessible_label,
            "org.example.Notes: Design Notes, active, selected, 1 of 4"
        );
        assert_eq!(
            model.entries[1].accessible_label,
            "org.example.Browser: Kestrel Docs, 2 of 4"
        );
        assert_eq!(
            model
                .entries
                .iter()
                .map(|entry| (entry.position, entry.total, entry.selected))
                .collect::<Vec<_>>(),
            [(1, 4, true), (2, 4, false), (3, 4, false), (4, 4, false)]
        );
    }

    fn row<'a>(
        capability: &'a WindowSwitcherCapabilityViewModel,
        label: &str,
    ) -> &'a super::WindowSwitcherCapabilityRowViewModel {
        capability
            .rows
            .iter()
            .find(|row| row.label == label)
            .expect("capability row")
    }

    #[test]
    fn supported_providers_report_window_actions_and_unimplemented_rows() {
        for backend in [
            WindowBackend::CosmicToplevel,
            WindowBackend::WlrForeignToplevel,
            WindowBackend::X11Ewmh,
        ] {
            let capability =
                WindowSwitcherCapabilityViewModel::from_provider(Some(backend), None, false);
            assert_eq!(capability.provider, backend.label());
            for label in [
                "List windows",
                "Window titles",
                "Activate",
                "Minimize",
                "Restore minimized",
            ] {
                assert_eq!(
                    row(&capability, label).state,
                    "Supported",
                    "{backend:?} {label}"
                );
            }
            for label in ["Close", "Previews", "Workspace and display filters"] {
                assert_eq!(
                    row(&capability, label).state,
                    "Not yet available",
                    "{backend:?} {label}"
                );
            }
            assert_eq!(capability.keyboard_model, KEYBOARD_MODEL);
            assert!(capability.flatpak_note.is_none());
        }
    }

    #[test]
    fn the_ext_toplevel_list_reports_listing_only_activation_unavailable() {
        let capability = WindowSwitcherCapabilityViewModel::from_provider(
            Some(WindowBackend::ExtForeignToplevelList),
            None,
            false,
        );
        assert_eq!(capability.provider, "ext foreign toplevel list");
        assert_eq!(row(&capability, "List windows").state, "Supported");
        assert_eq!(row(&capability, "Window titles").state, "Supported");
        for label in ["Activate", "Minimize", "Restore minimized"] {
            let row = row(&capability, label);
            assert_eq!(row.state, "Unavailable", "{label}");
            assert_eq!(
                row.detail, "listing only — activation unavailable",
                "{label}"
            );
        }
    }

    #[test]
    fn an_unavailable_desktop_names_no_window_list_exposed_and_gnome() {
        let unavailable = WindowProviderUnavailable {
            summary: "No supported Wayland window-list global observed.".to_owned(),
            remediation:
                "GNOME Shell exposes no window list to ordinary applications; use a compositor \
                 extension or X11 session."
                    .to_owned(),
        };
        let capability =
            WindowSwitcherCapabilityViewModel::from_provider(None, Some(&unavailable), false);
        assert!(capability.provider.contains("no window list exposed"));
        assert_eq!(capability.provider, "None — no window list exposed");
        for label in [
            "List windows",
            "Window titles",
            "Activate",
            "Minimize",
            "Restore minimized",
        ] {
            let row = row(&capability, label);
            assert_eq!(row.state, "Unavailable", "{label}");
            assert!(row.detail.contains("no window list exposed"), "{label}");
            assert!(row.detail.contains("GNOME"), "{label}");
        }
        assert_eq!(row(&capability, "Close").state, "Not yet available");
    }

    #[test]
    fn flatpak_names_the_sandbox_limit() {
        let capability = WindowSwitcherCapabilityViewModel::from_provider(
            Some(WindowBackend::WlrForeignToplevel),
            None,
            true,
        );
        let note = capability.flatpak_note.expect("Flatpak note");
        assert!(note.starts_with("Flatpak:"));
        assert!(note.contains("outside the sandbox are not visible"));
    }

    #[test]
    fn settings_reach_the_view_model_for_the_settings_page() {
        let snapshot = WindowSwitcherSnapshot::default();
        let mut presentation = presentation(&snapshot, false);
        presentation.settings = WindowSwitcherSettings {
            mode: SwitcherMode::AllWindows,
            include_minimized: false,
            include_fullscreen: false,
            reduce_motion: true,
        };
        let model = WindowSwitcherViewModel::from_presentation(presentation);
        assert_eq!(model.settings.mode, SwitcherMode::AllWindows);
        assert!(!model.settings.include_minimized);
        assert!(!model.settings.include_fullscreen);
        assert!(model.reduce_motion);
        assert!(model.settings.reduce_motion);
    }
}
