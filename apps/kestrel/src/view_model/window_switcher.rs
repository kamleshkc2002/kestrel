//! Window switcher: presentation state.

use kestrel_platform::windows::WindowHandle;
use kestrel_services::window_switcher::{WindowSwitcherEntry, WindowSwitcherSnapshot};

/// Inputs for the window switcher view.
pub(crate) struct WindowSwitcherPresentation<'a> {
    pub snapshot: &'a WindowSwitcherSnapshot,
    pub running: bool,
}

pub const SWITCHER_HINT: &str =
    "Tab or Down selects · Shift+Tab or Up goes back · Return switches · Escape closes";
const LISTING_ONLY_HINT: &str =
    "Listing only: this compositor cannot activate windows · Escape closes";
const EMPTY_HINT: &str = "No windows to switch between · Escape closes";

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
    /// Screen-reader label naming the application and window.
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
        }
    }
}

impl WindowSwitcherViewModel {
    pub(crate) fn from_presentation(presentation: WindowSwitcherPresentation<'_>) -> Self {
        let snapshot = presentation.snapshot;
        let entries = snapshot
            .entries
            .iter()
            .map(window_switcher_entry)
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
        }
    }
}

fn window_switcher_entry(entry: &WindowSwitcherEntry) -> WindowSwitcherEntryViewModel {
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
    WindowSwitcherEntryViewModel {
        handle: entry.handle,
        app_label,
        title,
        detail,
        active: entry.active,
        minimized: entry.minimized,
        fullscreen: entry.fullscreen,
        window_count: entry.window_count,
        accessible_label: accessible,
    }
}

#[cfg(test)]
mod tests {
    use kestrel_platform::windows::WindowHandle;
    use kestrel_services::window_switcher::{WindowSwitcherEntry, WindowSwitcherSnapshot};

    use super::{
        EMPTY_HINT, LISTING_ONLY_HINT, SWITCHER_HINT, WindowSwitcherPresentation,
        WindowSwitcherViewModel,
    };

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
        let model = WindowSwitcherViewModel::from_presentation(WindowSwitcherPresentation {
            snapshot: &snapshot,
            running: true,
        });
        assert_eq!(model.status, SWITCHER_HINT);
        assert_eq!(model.entries[0].app_label, "kitty");
        assert_eq!(model.entries[0].detail, "notes.txt · Active");
        assert_eq!(
            model.entries[0].accessible_label,
            "kitty: notes.txt, active"
        );
        assert_eq!(model.entries[1].app_label, "Unknown app");
        assert_eq!(model.entries[1].title, "Untitled window");
        assert_eq!(
            model.entries[1].accessible_label,
            "Unknown app: Untitled window"
        );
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
        let model = WindowSwitcherViewModel::from_presentation(WindowSwitcherPresentation {
            snapshot: &snapshot,
            running: true,
        });
        assert_eq!(model.status, LISTING_ONLY_HINT);

        snapshot.status = Some("ext foreign toplevel list cannot activate windows".to_owned());
        let model = WindowSwitcherViewModel::from_presentation(WindowSwitcherPresentation {
            snapshot: &snapshot,
            running: true,
        });
        assert_eq!(
            model.status,
            "ext foreign toplevel list cannot activate windows"
        );

        snapshot.entries.clear();
        snapshot.status = None;
        snapshot.can_activate = true;
        let model = WindowSwitcherViewModel::from_presentation(WindowSwitcherPresentation {
            snapshot: &snapshot,
            running: true,
        });
        assert_eq!(model.status, EMPTY_HINT);

        let stopped = WindowSwitcherViewModel::from_presentation(WindowSwitcherPresentation {
            snapshot: &snapshot,
            running: false,
        });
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
        let model = WindowSwitcherViewModel::from_presentation(WindowSwitcherPresentation {
            snapshot: &snapshot,
            running: true,
        });
        let row = &model.entries[0];
        assert_eq!(
            row.detail,
            "Design Notes · 3 windows · Active · Minimized · Fullscreen"
        );
        assert_eq!(
            row.accessible_label,
            "editor: Design Notes, 3 windows, active, minimized, fullscreen"
        );
        assert_eq!(row.window_count, 3);
        assert!(row.minimized && row.fullscreen);
    }
}
