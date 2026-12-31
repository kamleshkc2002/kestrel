//! Window switcher state machine.
//!
//! The switcher works from typed window snapshots and stays closed until it is
//! opened. Window titles live only in the in-memory snapshot and are never
//! logged.

use kestrel_platform::windows::{WindowHandle, WindowInfo};

pub const FEATURE_ID: &str = "windows.switcher";

/// One window offered by the switcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowSwitcherEntry {
    pub handle: WindowHandle,
    pub title: String,
    pub app_id: Option<String>,
    pub active: bool,
    pub minimized: bool,
}

impl From<WindowInfo> for WindowSwitcherEntry {
    fn from(window: WindowInfo) -> Self {
        Self {
            handle: window.handle,
            title: window.title,
            app_id: window.app_id,
            active: window.active,
            minimized: window.minimized,
        }
    }
}

/// Owned presentation state of the switcher.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WindowSwitcherSnapshot {
    pub open: bool,
    pub entries: Vec<WindowSwitcherEntry>,
    pub selected: Option<WindowHandle>,
    /// Whether the provider can switch to a window, not only list it.
    pub can_activate: bool,
    /// A status line set after the last action, such as an unsupported commit.
    pub status: Option<String>,
}

/// The direction a selection move takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitcherDirection {
    Forward,
    Backward,
}

/// The result of committing the selected window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitcherCommit {
    /// Activate this window and end the session.
    Activate(WindowHandle),
    /// The provider only lists windows; the session stays open.
    Unsupported { handle: WindowHandle },
    /// Nothing was selected or the session was already closed.
    None,
}

/// The switcher's pure selection and commit state.
#[derive(Debug, Default)]
pub struct SwitcherSession {
    open: bool,
    entries: Vec<WindowSwitcherEntry>,
    selected: Option<WindowHandle>,
    can_activate: bool,
    status: Option<String>,
}

impl SwitcherSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn selected(&self) -> Option<WindowHandle> {
        self.selected
    }

    /// A snapshot for rendering; titles stay owned by the service.
    pub fn snapshot(&self) -> WindowSwitcherSnapshot {
        WindowSwitcherSnapshot {
            open: self.open,
            entries: self.entries.clone(),
            selected: self.selected,
            can_activate: self.can_activate,
            status: self.status.clone(),
        }
    }

    /// Opens the switcher, or refreshes an open one while keeping a valid
    /// selection. The active window is selected first, else the first entry.
    pub fn open(&mut self, entries: Vec<WindowSwitcherEntry>, can_activate: bool) {
        let kept = self
            .open
            .then_some(self.selected)
            .flatten()
            .filter(|selected| entries.iter().any(|entry| entry.handle == *selected));
        let fallback = entries
            .iter()
            .find(|entry| entry.active)
            .or_else(|| entries.first())
            .map(|entry| entry.handle);
        self.open = true;
        self.entries = entries;
        self.can_activate = can_activate;
        self.status = None;
        self.selected = kept.or(fallback);
    }

    /// Moves the selection one step, wrapping around; an empty list is a no-op.
    pub fn move_selection(&mut self, direction: SwitcherDirection) {
        if !self.open || self.entries.is_empty() {
            return;
        }
        let Some(current) = self.selected.and_then(|selected| {
            self.entries
                .iter()
                .position(|entry| entry.handle == selected)
        }) else {
            self.selected = self.entries.first().map(|entry| entry.handle);
            return;
        };
        let len = self.entries.len();
        let next = match direction {
            SwitcherDirection::Forward => (current + 1) % len,
            SwitcherDirection::Backward => (current + len - 1) % len,
        };
        self.selected = Some(self.entries[next].handle);
    }

    /// Selects one listed window, for a row click. Returns whether it exists.
    pub fn select(&mut self, handle: WindowHandle) -> bool {
        if self.open && self.entries.iter().any(|entry| entry.handle == handle) {
            self.selected = Some(handle);
            true
        } else {
            false
        }
    }

    /// Commits the selection. An activatable provider ends the session;
    /// a listing-only provider keeps it open so the reason can be shown.
    pub fn commit(&mut self) -> SwitcherCommit {
        if !self.open {
            return SwitcherCommit::None;
        }
        let Some(handle) = self.selected else {
            return SwitcherCommit::None;
        };
        if !self.entries.iter().any(|entry| entry.handle == handle) {
            self.selected = None;
            return SwitcherCommit::None;
        }
        if self.can_activate {
            self.cancel();
            SwitcherCommit::Activate(handle)
        } else {
            SwitcherCommit::Unsupported { handle }
        }
    }

    /// Ends the session without activating a window.
    pub fn cancel(&mut self) {
        *self = Self::default();
    }

    /// Replaces the status line shown under the list.
    pub fn set_status(&mut self, status: Option<String>) {
        self.status = status;
    }
}

#[cfg(test)]
mod tests {
    use kestrel_platform::windows::WindowHandle;

    use super::{SwitcherCommit, SwitcherDirection, SwitcherSession, WindowSwitcherEntry};

    fn entry(handle: u64, active: bool) -> WindowSwitcherEntry {
        WindowSwitcherEntry {
            handle: WindowHandle(handle),
            title: format!("Window {handle}"),
            app_id: Some(format!("app{handle}")),
            active,
            minimized: false,
        }
    }

    #[test]
    fn initial_selection_prefers_the_active_window_or_the_first_entry() {
        let mut session = SwitcherSession::new();
        session.open(vec![entry(1, false), entry(2, true), entry(3, false)], true);
        assert_eq!(session.selected(), Some(WindowHandle(2)));

        session.cancel();
        session.open(vec![entry(1, false), entry(2, false)], true);
        assert_eq!(session.selected(), Some(WindowHandle(1)));

        session.cancel();
        session.open(Vec::new(), true);
        assert_eq!(session.selected(), None);
        assert!(session.is_open());
    }

    #[test]
    fn selection_wraps_forward_and_backward_and_ignores_empty_lists() {
        let mut session = SwitcherSession::new();
        session.open(
            vec![entry(1, false), entry(2, false), entry(3, false)],
            true,
        );
        assert_eq!(session.selected(), Some(WindowHandle(1)));

        session.move_selection(SwitcherDirection::Backward);
        assert_eq!(
            session.selected(),
            Some(WindowHandle(3)),
            "wraps to the last"
        );
        session.move_selection(SwitcherDirection::Forward);
        assert_eq!(
            session.selected(),
            Some(WindowHandle(1)),
            "wraps to the first"
        );
        session.move_selection(SwitcherDirection::Forward);
        session.move_selection(SwitcherDirection::Forward);
        assert_eq!(session.selected(), Some(WindowHandle(3)));

        session.open(Vec::new(), true);
        session.move_selection(SwitcherDirection::Forward);
        session.move_selection(SwitcherDirection::Backward);
        assert_eq!(session.selected(), None, "an empty list is a no-op");
    }

    #[test]
    fn commit_returns_the_selected_handle_once_and_closes() {
        let mut session = SwitcherSession::new();
        session.open(vec![entry(1, false), entry(2, true)], true);
        assert_eq!(session.commit(), SwitcherCommit::Activate(WindowHandle(2)));
        assert!(!session.is_open());
        assert_eq!(
            session.commit(),
            SwitcherCommit::None,
            "a closed session commits nothing"
        );
    }

    #[test]
    fn listing_only_commit_is_unsupported_and_keeps_the_session_open() {
        let mut session = SwitcherSession::new();
        session.open(vec![entry(1, false), entry(2, true)], false);
        assert_eq!(
            session.commit(),
            SwitcherCommit::Unsupported {
                handle: WindowHandle(2)
            }
        );
        assert!(session.is_open());
        assert_eq!(session.selected(), Some(WindowHandle(2)));
    }

    #[test]
    fn cancel_and_focus_loss_commit_nothing() {
        let mut session = SwitcherSession::new();
        session.open(vec![entry(1, true)], true);
        session.cancel();
        assert!(!session.is_open());
        assert_eq!(session.commit(), SwitcherCommit::None);
        assert!(
            session.snapshot().entries.is_empty(),
            "titles do not linger after close"
        );
    }

    #[test]
    fn reopening_refreshes_entries_and_keeps_a_valid_selection() {
        let mut session = SwitcherSession::new();
        session.open(vec![entry(1, true), entry(2, false)], true);
        session.move_selection(SwitcherDirection::Forward);
        assert_eq!(session.selected(), Some(WindowHandle(2)));

        session.open(vec![entry(2, false), entry(3, true)], true);
        assert_eq!(
            session.selected(),
            Some(WindowHandle(2)),
            "a still-present selection survives a refresh"
        );

        session.open(vec![entry(3, true), entry(4, false)], true);
        assert_eq!(
            session.selected(),
            Some(WindowHandle(3)),
            "a removed selection falls back to the active window"
        );

        assert!(session.select(WindowHandle(4)));
        assert_eq!(session.selected(), Some(WindowHandle(4)));
        assert!(
            !session.select(WindowHandle(9)),
            "an unknown handle changes nothing"
        );
        assert_eq!(session.selected(), Some(WindowHandle(4)));
    }
}
