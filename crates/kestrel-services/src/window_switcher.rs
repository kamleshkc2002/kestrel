//! Window switcher state machine and recency ordering.
//!
//! The switcher works from typed window snapshots and stays closed until it is
//! opened. Window titles live only in the in-memory entries and are never
//! stored in focus history or logged.

use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

pub use kestrel_core::SwitcherMode;
use kestrel_core::WindowSwitcherSettings;
use kestrel_platform::windows::{WindowHandle, WindowInfo};

pub const FEATURE_ID: &str = "windows.switcher";
/// Focus records kept in memory for ordering windows.
pub const FOCUS_HISTORY_LIMIT: usize = 256;
/// Focus records older than this are dropped.
pub const FOCUS_HISTORY_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Listing and filtering choices for one switcher session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitcherOptions {
    pub mode: SwitcherMode,
    pub include_minimized: bool,
    pub include_fullscreen: bool,
}

impl Default for SwitcherOptions {
    fn default() -> Self {
        Self {
            mode: SwitcherMode::Applications,
            include_minimized: true,
            include_fullscreen: true,
        }
    }
}

impl From<WindowSwitcherSettings> for SwitcherOptions {
    fn from(settings: WindowSwitcherSettings) -> Self {
        Self {
            mode: settings.mode,
            include_minimized: settings.include_minimized,
            include_fullscreen: settings.include_fullscreen,
        }
    }
}

/// Provider capability facts the switcher presents alongside its list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwitcherAvailability {
    /// Whether the provider can activate a window, not only list it.
    pub can_activate: bool,
    /// Whether activating a minimized window restores it first.
    pub can_restore_minimized: bool,
    /// Why the workspace filter is unavailable, when it is.
    pub workspace_filter_unavailable: Option<String>,
    /// Why the display filter is unavailable, when it is.
    pub display_filter_unavailable: Option<String>,
}

/// One window offered by the switcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowSwitcherEntry {
    pub handle: WindowHandle,
    pub title: String,
    pub app_id: Option<String>,
    pub active: bool,
    pub minimized: bool,
    pub fullscreen: bool,
    /// How many open windows this entry represents, at least one.
    pub window_count: usize,
}

impl From<WindowInfo> for WindowSwitcherEntry {
    fn from(window: WindowInfo) -> Self {
        Self {
            handle: window.handle,
            title: window.title,
            app_id: window.app_id,
            active: window.active,
            minimized: window.minimized,
            fullscreen: window.fullscreen,
            window_count: 1,
        }
    }
}

/// Owned presentation state of the switcher.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WindowSwitcherSnapshot {
    pub open: bool,
    pub entries: Vec<WindowSwitcherEntry>,
    pub selected: Option<WindowHandle>,
    pub mode: SwitcherMode,
    pub options: SwitcherOptions,
    /// Why workspace filtering is unavailable, when the provider cannot report it.
    pub workspace_filter_unavailable: Option<String>,
    /// Why display filtering is unavailable, when the provider cannot report it.
    pub display_filter_unavailable: Option<String>,
    /// Whether the provider can switch to a window, not only list it.
    pub can_activate: bool,
    /// Whether choosing a minimized window restores it before raising it.
    pub can_restore_minimized: bool,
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

/// One remembered focus event; never contains a window title.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FocusRecord {
    handle: WindowHandle,
    app_id: Option<String>,
    sequence: u64,
    at: Instant,
}

/// Bounded focus-use history for ordering windows.
///
/// Records keep only a window handle, an optional normalized application ID,
/// a monotonic sequence, and when the focus happened.
#[derive(Debug, Clone, Default)]
pub struct FocusHistory {
    records: Vec<FocusRecord>,
    next_sequence: u64,
    last_provider_sequence: u64,
}

fn normalized_app_id(app_id: Option<&str>) -> Option<String> {
    let app_id = app_id?.trim();
    if app_id.is_empty() {
        return None;
    }
    Some(
        app_id
            .strip_suffix(".desktop")
            .unwrap_or(app_id)
            .to_ascii_lowercase(),
    )
}

impl FocusHistory {
    /// Records that `handle` was just focused.
    pub fn record(&mut self, handle: WindowHandle, app_id: Option<&str>) {
        self.record_at(handle, app_id, Instant::now());
    }

    /// Records a focus event at `now`, for bounded-time tests.
    pub fn record_at(&mut self, handle: WindowHandle, app_id: Option<&str>, now: Instant) {
        let normalized = normalized_app_id(app_id);
        let app_id = normalized.or_else(|| {
            self.records
                .iter()
                .find(|record| record.handle == handle)
                .and_then(|record| record.app_id.clone())
        });
        self.records.retain(|record| record.handle != handle);
        self.next_sequence = self.next_sequence.saturating_add(1);
        self.records.push(FocusRecord {
            handle,
            app_id,
            sequence: self.next_sequence,
            at: now,
        });
        self.prune(now);
    }

    /// Records newly reported provider focus sequences in provider order.
    pub fn observe<'a>(&mut self, windows: impl IntoIterator<Item = &'a WindowInfo>) {
        self.observe_at(windows, Instant::now());
    }

    /// Records newly reported provider focus sequences at `now`.
    pub fn observe_at<'a>(
        &mut self,
        windows: impl IntoIterator<Item = &'a WindowInfo>,
        now: Instant,
    ) {
        let mut observed = windows
            .into_iter()
            .filter_map(|window| {
                let sequence = window.focus_sequence?;
                (sequence > self.last_provider_sequence).then_some((window, sequence))
            })
            .collect::<Vec<_>>();
        observed.sort_by_key(|(_, sequence)| *sequence);
        for (window, sequence) in observed {
            if sequence <= self.last_provider_sequence {
                continue;
            }
            self.last_provider_sequence = sequence;
            self.record_at(window.handle, window.app_id.as_deref(), now);
        }
        self.prune(now);
    }

    /// Drops provider-local focus records and sequence state after a disconnect
    /// or reconnect, since new Wayland providers allocate window handles from 1.
    pub fn reset_provider_history(&mut self) {
        self.records.clear();
        self.last_provider_sequence = 0;
    }

    /// Drops records whose window is no longer open.
    pub fn retain_open(&mut self, open: &HashSet<WindowHandle>) {
        self.records.retain(|record| open.contains(&record.handle));
    }

    /// Drops records older than the age bound and beyond the count bound.
    pub fn prune(&mut self, now: Instant) {
        self.records
            .retain(|record| now.saturating_duration_since(record.at) <= FOCUS_HISTORY_MAX_AGE);
        if self.records.len() > FOCUS_HISTORY_LIMIT {
            self.records.sort_by_key(|record| record.sequence);
            let excess = self.records.len() - FOCUS_HISTORY_LIMIT;
            self.records.drain(..excess);
        }
    }

    /// The recorded sequence for a window, when history knows it.
    pub fn sequence_for(&self, handle: WindowHandle) -> Option<u64> {
        self.records
            .iter()
            .find(|record| record.handle == handle)
            .map(|record| record.sequence)
    }

    /// The most recent recorded sequence for an application, when known.
    pub fn app_sequence(&self, app_id: Option<&str>) -> Option<u64> {
        let app_id = normalized_app_id(app_id)?;
        self.records
            .iter()
            .filter(|record| record.app_id.as_deref() == Some(app_id.as_str()))
            .map(|record| record.sequence)
            .max()
    }

    /// Number of records kept.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether no focus has been remembered yet.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

/// The switcher's pure selection and commit state.
#[derive(Debug, Default)]
pub struct SwitcherSession {
    open: bool,
    entries: Vec<WindowSwitcherEntry>,
    selected: Option<WindowHandle>,
    mode: SwitcherMode,
    options: SwitcherOptions,
    workspace_filter_unavailable: Option<String>,
    display_filter_unavailable: Option<String>,
    can_activate: bool,
    can_restore_minimized: bool,
    status: Option<String>,
    history: FocusHistory,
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

    /// The remembered focus history, for diagnostics and tests.
    pub fn focus_history(&self) -> &FocusHistory {
        &self.history
    }

    /// A snapshot for rendering; titles stay owned by the service.
    pub fn snapshot(&self) -> WindowSwitcherSnapshot {
        WindowSwitcherSnapshot {
            open: self.open,
            entries: self.entries.clone(),
            selected: self.selected,
            mode: self.mode,
            options: self.options,
            workspace_filter_unavailable: self.workspace_filter_unavailable.clone(),
            display_filter_unavailable: self.display_filter_unavailable.clone(),
            can_activate: self.can_activate,
            can_restore_minimized: self.can_restore_minimized,
            status: self.status.clone(),
        }
    }

    /// Remembers a focus event for ordering future lists.
    pub fn record_focus(&mut self, handle: WindowHandle, app_id: Option<&str>) {
        self.history.record(handle, app_id);
    }

    /// Records updated provider focus sequences for ordering future lists.
    pub fn observe_focus<'a>(&mut self, windows: impl IntoIterator<Item = &'a WindowInfo>) {
        self.history.observe(windows);
    }

    /// Clears provider-local focus history when a window provider disconnects.
    pub fn reset_provider_history(&mut self) {
        self.history.reset_provider_history();
    }

    /// Opens the switcher, or refreshes an open one while keeping a valid
    /// selection. Closed windows leave the list and the focus history.
    pub fn open(
        &mut self,
        windows: &[WindowInfo],
        options: SwitcherOptions,
        availability: SwitcherAvailability,
    ) {
        self.mode = options.mode;
        self.options = options;
        self.workspace_filter_unavailable = availability.workspace_filter_unavailable;
        self.display_filter_unavailable = availability.display_filter_unavailable;
        self.can_activate = availability.can_activate;
        self.can_restore_minimized = availability.can_restore_minimized;
        let now = Instant::now();
        self.history.observe_at(windows.iter(), now);
        let open_handles = windows
            .iter()
            .map(|window| window.handle)
            .collect::<HashSet<_>>();
        self.history.retain_open(&open_handles);
        self.history.prune(now);
        let entries = build_entries(windows, options, &self.history);
        self.status = None;
        self.replace_entries(entries);
    }

    /// Restores the entries and selection after an activation request failed.
    pub fn restore_entries(
        &mut self,
        entries: Vec<WindowSwitcherEntry>,
        selected: Option<WindowHandle>,
    ) {
        self.replace_entries(entries);
        if let Some(selected) =
            selected.filter(|handle| self.entries.iter().any(|entry| entry.handle == *handle))
        {
            self.selected = Some(selected);
        }
    }

    fn replace_entries(&mut self, entries: Vec<WindowSwitcherEntry>) {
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

    /// Ends the session without activating a window. Window titles are dropped;
    /// remembered focus and the listing configuration survive.
    pub fn cancel(&mut self) {
        self.open = false;
        self.entries.clear();
        self.selected = None;
        self.status = None;
    }

    /// Replaces the status line shown under the list.
    pub fn set_status(&mut self, status: Option<String>) {
        self.status = status;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct RecencyKey {
    active: bool,
    recorded: bool,
    sequence: u64,
}

fn recency_key(window: &WindowInfo, history: &FocusHistory) -> RecencyKey {
    let recorded = history.sequence_for(window.handle);
    RecencyKey {
        active: window.active,
        recorded: recorded.is_some(),
        sequence: recorded.or(window.focus_sequence).unwrap_or(0),
    }
}

/// Whether a provider window is a real offerable window under the options.
fn offerable(window: &WindowInfo, options: SwitcherOptions) -> bool {
    let blank_identity =
        window.title.trim().is_empty() && normalized_app_id(window.app_id.as_deref()).is_none();
    if blank_identity && !window.active && !window.minimized && !window.fullscreen {
        return false;
    }
    if window.minimized && !options.include_minimized {
        return false;
    }
    if window.fullscreen && !options.include_fullscreen {
        return false;
    }
    true
}

fn entry_from(window: &WindowInfo, window_count: usize) -> WindowSwitcherEntry {
    WindowSwitcherEntry {
        handle: window.handle,
        title: window.title.clone(),
        app_id: window.app_id.clone(),
        active: window.active,
        minimized: window.minimized,
        fullscreen: window.fullscreen,
        window_count,
    }
}

fn build_entries(
    windows: &[WindowInfo],
    options: SwitcherOptions,
    history: &FocusHistory,
) -> Vec<WindowSwitcherEntry> {
    let mut seen = HashSet::new();
    let mut ranked = windows
        .iter()
        .enumerate()
        .filter(|(_, window)| seen.insert(window.handle) && offerable(window, options))
        .map(|(index, window)| (index, window, recency_key(window, history)))
        .collect::<Vec<_>>();
    ranked.sort_by(|left, right| right.2.cmp(&left.2).then(left.0.cmp(&right.0)));
    match options.mode {
        SwitcherMode::AllWindows => ranked
            .into_iter()
            .map(|(_, window, _)| entry_from(window, 1))
            .collect(),
        SwitcherMode::Applications => {
            let mut groups: Vec<(Option<String>, &WindowInfo, usize)> = Vec::new();
            for (_, window, _) in ranked {
                let app_id = normalized_app_id(window.app_id.as_deref());
                if let Some(app_id) = &app_id {
                    if let Some((_, _, count)) = groups
                        .iter_mut()
                        .find(|(group_id, _, _)| group_id.as_deref() == Some(app_id.as_str()))
                    {
                        *count += 1;
                        continue;
                    }
                }
                groups.push((app_id, window, 1));
            }
            groups
                .into_iter()
                .map(|(_, window, count)| entry_from(window, count))
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use kestrel_platform::windows::{WindowHandle, WindowInfo};

    use super::{
        FOCUS_HISTORY_LIMIT, FOCUS_HISTORY_MAX_AGE, FocusHistory, SwitcherAvailability,
        SwitcherCommit, SwitcherDirection, SwitcherMode, SwitcherOptions, SwitcherSession,
        WindowSwitcherEntry,
    };

    fn window(handle: u64, title: &str, app_id: Option<&str>, active: bool) -> WindowInfo {
        WindowInfo {
            handle: WindowHandle(handle),
            title: title.to_owned(),
            app_id: app_id.map(str::to_owned),
            active,
            minimized: false,
            fullscreen: false,
            focus_sequence: None,
        }
    }

    fn availability() -> SwitcherAvailability {
        SwitcherAvailability {
            can_activate: true,
            can_restore_minimized: true,
            workspace_filter_unavailable: None,
            display_filter_unavailable: None,
        }
    }

    fn options(mode: SwitcherMode) -> SwitcherOptions {
        SwitcherOptions {
            mode,
            include_minimized: true,
            include_fullscreen: true,
        }
    }

    fn handles(session: &SwitcherSession) -> Vec<u64> {
        session
            .snapshot()
            .entries
            .iter()
            .map(|entry| entry.handle.0)
            .collect()
    }

    #[test]
    fn initial_selection_prefers_the_active_window_or_the_first_entry() {
        let mut session = SwitcherSession::new();
        session.open(
            &[
                window(1, "Window 1", Some("app1"), false),
                window(2, "Window 2", Some("app2"), true),
                window(3, "Window 3", Some("app3"), false),
            ],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        assert_eq!(session.selected(), Some(WindowHandle(2)));

        session.cancel();
        session.open(
            &[
                window(1, "Window 1", Some("app1"), false),
                window(2, "Window 2", Some("app2"), false),
            ],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        assert_eq!(session.selected(), Some(WindowHandle(1)));

        session.cancel();
        session.open(&[], options(SwitcherMode::AllWindows), availability());
        assert_eq!(session.selected(), None);
        assert!(session.is_open());
    }

    #[test]
    fn selection_wraps_forward_and_backward_and_ignores_empty_lists() {
        let mut session = SwitcherSession::new();
        session.open(
            &[
                window(1, "Window 1", Some("app1"), false),
                window(2, "Window 2", Some("app2"), false),
                window(3, "Window 3", Some("app3"), false),
                window(4, "Window 4", Some("app4"), false),
                window(5, "Window 5", Some("app5"), false),
                window(6, "Window 6", Some("app6"), false),
            ],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        // Provider index is the deterministic tiebreak when nothing has focus.
        assert_eq!(
            handles(&session),
            [1, 2, 3, 4, 5, 6],
            "no focus history keeps the provider order"
        );
        assert_eq!(session.selected(), Some(WindowHandle(1)));

        session.move_selection(SwitcherDirection::Backward);
        assert_eq!(
            session.selected(),
            Some(WindowHandle(6)),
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

        session.open(&[], options(SwitcherMode::AllWindows), availability());
        session.move_selection(SwitcherDirection::Forward);
        session.move_selection(SwitcherDirection::Backward);
        assert_eq!(session.selected(), None, "an empty list is a no-op");
    }

    #[test]
    fn commit_returns_the_selected_handle_once_and_closes() {
        let mut session = SwitcherSession::new();
        session.open(
            &[
                window(1, "Window 1", Some("app1"), false),
                window(2, "Window 2", Some("app2"), true),
            ],
            options(SwitcherMode::AllWindows),
            availability(),
        );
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
        session.open(
            &[
                window(1, "Window 1", Some("app1"), false),
                window(2, "Window 2", Some("app2"), true),
            ],
            options(SwitcherMode::AllWindows),
            SwitcherAvailability {
                can_activate: false,
                can_restore_minimized: false,
                workspace_filter_unavailable: Some("generic list has no workspaces".to_owned()),
                display_filter_unavailable: Some("generic list has no displays".to_owned()),
            },
        );
        assert_eq!(
            session.commit(),
            SwitcherCommit::Unsupported {
                handle: WindowHandle(2)
            }
        );
        assert!(session.is_open());
        assert_eq!(session.selected(), Some(WindowHandle(2)));
        let snapshot = session.snapshot();
        assert!(!snapshot.can_activate);
        assert!(!snapshot.can_restore_minimized);
        assert_eq!(
            snapshot.workspace_filter_unavailable.as_deref(),
            Some("generic list has no workspaces")
        );
        assert_eq!(
            snapshot.display_filter_unavailable.as_deref(),
            Some("generic list has no displays")
        );
    }

    #[test]
    fn cancel_and_focus_loss_commit_nothing() {
        let mut session = SwitcherSession::new();
        session.open(
            &[window(1, "Window 1", Some("app1"), true)],
            options(SwitcherMode::AllWindows),
            availability(),
        );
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
        session.open(
            &[
                window(1, "Window 1", Some("app1"), true),
                window(2, "Window 2", Some("app2"), false),
            ],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        session.move_selection(SwitcherDirection::Forward);
        assert_eq!(session.selected(), Some(WindowHandle(2)));

        session.open(
            &[
                window(2, "Window 2", Some("app2"), false),
                window(3, "Window 3", Some("app3"), true),
            ],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        assert_eq!(
            session.selected(),
            Some(WindowHandle(2)),
            "a still-present selection survives a refresh"
        );

        session.open(
            &[
                window(3, "Window 3", Some("app3"), true),
                window(4, "Window 4", Some("app4"), false),
            ],
            options(SwitcherMode::AllWindows),
            availability(),
        );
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

    #[test]
    fn mru_ordering_uses_focus_sequence_and_commits() {
        let mut first = window(1, "One", Some("app1"), false);
        first.focus_sequence = Some(1);
        let mut second = window(2, "Two", Some("app2"), false);
        second.focus_sequence = Some(3);
        let mut third = window(3, "Three", Some("app3"), false);
        third.focus_sequence = Some(2);
        let windows = [first.clone(), second.clone(), third.clone()];
        let mut session = SwitcherSession::new();
        session.open(&windows, options(SwitcherMode::AllWindows), availability());
        assert_eq!(
            handles(&session),
            [2, 3, 1],
            "the higher provider focus sequence is more recent"
        );

        // A commit after the provider snapshot ranks above older provider seqs.
        session.record_focus(WindowHandle(1), Some("app1"));
        session.open(&windows, options(SwitcherMode::AllWindows), availability());
        assert_eq!(handles(&session), [1, 2, 3]);

        // Active windows rank ahead of recorded history.
        let mut active_first = first;
        active_first.active = true;
        session.record_focus(WindowHandle(3), Some("app3"));
        session.open(
            &[active_first, second, third],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        assert_eq!(handles(&session), [1, 3, 2]);

        // Provider focus events observed later than a commit rank ahead of it.
        let mut newer = window(3, "Three", Some("app3"), false);
        newer.focus_sequence = Some(9);
        session.record_focus(WindowHandle(1), Some("app1"));
        session.open(
            &[newer, window(1, "One", Some("app1"), false)],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        assert_eq!(handles(&session), [3, 1]);
    }

    #[test]
    fn focus_history_is_bounded_by_count_and_age_and_stores_no_titles() {
        let base = Instant::now();
        let mut history = FocusHistory::default();
        for handle in 1..=(FOCUS_HISTORY_LIMIT as u64 + 44) {
            history.record_at(
                WindowHandle(handle),
                Some("Org.Example.Editor.desktop"),
                base,
            );
        }
        assert_eq!(history.len(), FOCUS_HISTORY_LIMIT);
        assert_eq!(
            history.sequence_for(WindowHandle(1)),
            None,
            "oldest records are dropped at the count bound"
        );
        assert!(
            history
                .sequence_for(WindowHandle(FOCUS_HISTORY_LIMIT as u64 + 44))
                .is_some()
        );
        assert_eq!(
            history.app_sequence(Some("org.example.editor")),
            history.sequence_for(WindowHandle(FOCUS_HISTORY_LIMIT as u64 + 44))
        );

        let age_base = base + Duration::from_secs(100);
        let mut aged = FocusHistory::default();
        aged.record_at(WindowHandle(7), Some("app"), age_base);
        aged.prune(age_base + FOCUS_HISTORY_MAX_AGE);
        assert_eq!(aged.len(), 1, "a record at the age bound is kept");
        aged.prune(age_base + FOCUS_HISTORY_MAX_AGE + Duration::from_secs(1));
        assert_eq!(
            aged.len(),
            0,
            "a record older than the age bound is dropped"
        );

        let mut titled = window(9, "Secret Project Title", Some("editor"), false);
        titled.focus_sequence = Some(5);
        let mut session = SwitcherSession::new();
        session.open(&[titled], options(SwitcherMode::AllWindows), availability());
        assert_eq!(session.focus_history().len(), 1);
        let debug = format!("{:?}", session.focus_history());
        assert!(
            !debug.contains("Secret Project Title"),
            "focus history stores no window titles: {debug}"
        );
        session.cancel();
        let snapshot_debug = format!("{:?}", session.snapshot());
        assert!(!snapshot_debug.contains("Secret Project Title"));
    }

    #[test]
    fn applications_mode_collapses_one_entry_per_app_and_never_emits_blanks() {
        let mut active = window(1, "Design Notes", Some("editor"), true);
        active.minimized = true;
        let other = window(2, "Reference", Some("editor"), false);
        let notes = window(3, "Todo", Some("notes"), false);
        let floating = window(4, "Floating", None, false);
        let blank = window(5, "", None, false);
        let mut minimized_unknown = window(6, "", None, false);
        minimized_unknown.minimized = true;
        let windows = [
            other.clone(),
            active.clone(),
            notes.clone(),
            floating.clone(),
            blank,
            minimized_unknown.clone(),
        ];
        let mut session = SwitcherSession::new();
        session.open(
            &windows,
            options(SwitcherMode::Applications),
            availability(),
        );
        let snapshot = session.snapshot();
        assert_eq!(
            snapshot
                .entries
                .iter()
                .map(|entry| (entry.handle.0, entry.window_count))
                .collect::<Vec<_>>(),
            [(1, 2), (3, 1), (4, 1), (6, 1)],
            "one entry per app keeps its most recently used window and count; unknown windows stay separate and blank helpers are dropped"
        );
        assert_eq!(snapshot.entries[0].title, "Design Notes");
        assert!(
            snapshot.entries[0].minimized,
            "minimized entries stay marked"
        );

        // Closing every window of an app removes it without a blank entry.
        session.open(
            &[notes.clone(), floating.clone()],
            options(SwitcherMode::Applications),
            availability(),
        );
        assert_eq!(
            session
                .snapshot()
                .entries
                .iter()
                .map(|entry| entry.handle.0)
                .collect::<Vec<_>>(),
            [3, 4]
        );
        assert!(
            session
                .snapshot()
                .entries
                .iter()
                .all(|entry| !entry.app_id.as_deref().is_some_and(str::is_empty))
        );

        // AllWindows lists every included window in the same order.
        session.open(&windows, options(SwitcherMode::AllWindows), availability());
        assert_eq!(
            handles(&session),
            [1, 2, 3, 4, 6],
            "all windows keeps each window with count one"
        );
        assert!(
            session
                .snapshot()
                .entries
                .iter()
                .all(|entry| entry.window_count == 1)
        );

        // Same app ids with different casing and desktop suffix collapse.
        let mut desktop = window(10, "One", Some("org.example.Editor.desktop"), false);
        desktop.focus_sequence = Some(1);
        let mut plain = window(11, "Two", Some("org.example.editor"), false);
        plain.focus_sequence = Some(2);
        session.open(
            &[desktop, plain],
            options(SwitcherMode::Applications),
            availability(),
        );
        let snapshot = session.snapshot();
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].handle, WindowHandle(11));
        assert_eq!(snapshot.entries[0].window_count, 2);
    }

    #[test]
    fn include_minimized_and_fullscreen_filter_entries_and_keep_badges() {
        let mut minimized = window(1, "Hidden Help", Some("help"), false);
        minimized.minimized = true;
        let mut fullscreen = window(2, "Game", Some("game"), false);
        fullscreen.fullscreen = true;
        let normal = window(3, "Editor", Some("editor"), false);
        let windows = [minimized, fullscreen.clone(), normal];

        let mut session = SwitcherSession::new();
        session.open(&windows, options(SwitcherMode::AllWindows), availability());
        let entries = session.snapshot().entries;
        assert_eq!(entries.len(), 3);
        assert!(entries[0].minimized);
        assert!(entries[1].fullscreen);
        assert_eq!(entries[1].title, "Game", "fullscreen keeps its title");

        session.open(
            &windows,
            SwitcherOptions {
                mode: SwitcherMode::AllWindows,
                include_minimized: false,
                include_fullscreen: true,
            },
            availability(),
        );
        assert_eq!(
            session
                .snapshot()
                .entries
                .iter()
                .map(|entry| entry.handle.0)
                .collect::<Vec<_>>(),
            [2, 3]
        );

        session.open(
            &windows,
            SwitcherOptions {
                mode: SwitcherMode::AllWindows,
                include_minimized: true,
                include_fullscreen: false,
            },
            availability(),
        );
        assert_eq!(
            session
                .snapshot()
                .entries
                .iter()
                .map(|entry| entry.handle.0)
                .collect::<Vec<_>>(),
            [1, 3]
        );

        session.open(
            &windows,
            SwitcherOptions {
                mode: SwitcherMode::AllWindows,
                include_minimized: false,
                include_fullscreen: false,
            },
            availability(),
        );
        assert_eq!(
            session
                .snapshot()
                .entries
                .iter()
                .map(|entry| entry.handle.0)
                .collect::<Vec<_>>(),
            [3]
        );
    }

    #[test]
    fn closed_windows_leave_list_and_history_and_reopening_adds_one_entry() {
        let mut one = window(1, "One", Some("app1"), true);
        one.focus_sequence = Some(1);
        let mut two = window(2, "Two", Some("app2"), false);
        two.focus_sequence = Some(3);
        let mut three = window(3, "Three", Some("app3"), false);
        three.focus_sequence = Some(2);
        let all = [one.clone(), two.clone(), three.clone()];

        let mut session = SwitcherSession::new();
        session.open(&all, options(SwitcherMode::AllWindows), availability());
        assert_eq!(handles(&session), [1, 2, 3]);
        assert!(session.select(WindowHandle(2)));

        // Window 2 stays open while 3 closes: selection is undisturbed.
        let mut two_focused = two.clone();
        two_focused.focus_sequence = Some(4);
        session.open(
            &[one.clone(), two_focused.clone()],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        assert_eq!(handles(&session), [1, 2]);
        assert_eq!(session.selected(), Some(WindowHandle(2)));
        assert_eq!(
            session.focus_history().sequence_for(WindowHandle(3)),
            None,
            "closed windows leave focus history"
        );

        // Window 2 closes too: the selection clamps to a valid entry.
        session.open(
            &[one.clone(), three.clone()],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        assert_eq!(handles(&session), [1, 3]);
        assert_eq!(session.selected(), Some(WindowHandle(1)));
        assert_eq!(
            session.focus_history().sequence_for(WindowHandle(2)),
            None,
            "a closed window is removed from history"
        );

        // Reopening adds one entry, never a duplicate, at its new focus position.
        let mut reopened = window(2, "Two", Some("app2"), false);
        reopened.focus_sequence = Some(7);
        let mut one_inactive = one;
        one_inactive.active = false;
        session.open(
            &[one_inactive, three, reopened],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        assert_eq!(handles(&session), [2, 1, 3]);
        assert_eq!(
            handles(&session)
                .iter()
                .filter(|handle| **handle == 2)
                .count(),
            1,
            "a reopened window appears once"
        );
    }

    #[test]
    fn listing_only_provider_orders_windows_and_keeps_restore_disabled() {
        let mut a = window(1, "A", Some("app1"), false);
        a.focus_sequence = Some(1);
        let mut b = window(2, "B", Some("app2"), false);
        b.focus_sequence = Some(4);
        let mut c = window(3, "C", Some("app3"), false);
        c.focus_sequence = Some(2);
        let mut session = SwitcherSession::new();
        session.open(
            &[a, b, c],
            options(SwitcherMode::AllWindows),
            SwitcherAvailability {
                can_activate: false,
                can_restore_minimized: false,
                workspace_filter_unavailable: Some("no workspace reporting".to_owned()),
                display_filter_unavailable: Some("no display reporting".to_owned()),
            },
        );
        assert_eq!(handles(&session), [2, 3, 1]);
        let snapshot = session.snapshot();
        assert!(!snapshot.can_activate);
        assert!(!snapshot.can_restore_minimized);
        assert_eq!(snapshot.mode, SwitcherMode::AllWindows);
        assert_eq!(
            snapshot.options,
            SwitcherOptions {
                mode: SwitcherMode::AllWindows,
                include_minimized: true,
                include_fullscreen: true,
            }
        );
        assert!(snapshot.workspace_filter_unavailable.is_some());
        assert!(snapshot.display_filter_unavailable.is_some());
        assert_eq!(
            session.commit(),
            SwitcherCommit::Unsupported {
                handle: WindowHandle(2)
            }
        );
    }

    #[test]
    fn failed_activation_can_restore_entries_and_selection() {
        let mut session = SwitcherSession::new();
        session.open(
            &[
                window(1, "One", Some("app1"), true),
                window(2, "Two", Some("app2"), false),
            ],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        let entries = session.snapshot().entries;
        assert_eq!(session.commit(), SwitcherCommit::Activate(WindowHandle(1)));
        assert!(!session.is_open());
        let saved_selected = Some(WindowHandle(2));
        session.restore_entries(entries.clone(), saved_selected);
        assert!(session.is_open());
        assert_eq!(session.selected(), Some(WindowHandle(2)));
        assert_eq!(session.snapshot().entries, entries);
        assert_eq!(session.snapshot().mode, SwitcherMode::AllWindows);
    }

    #[test]
    fn entry_conversion_keeps_fullscreen_and_a_single_window_count() {
        let mut window = window(1, "Game", Some("game"), false);
        window.fullscreen = true;
        let entry = WindowSwitcherEntry::from(window);
        assert!(entry.fullscreen);
        assert_eq!(entry.window_count, 1);
    }

    #[test]
    fn provider_reset_drops_stale_records_when_reconnected_handles_reuse_ids() {
        let mut session = SwitcherSession::new();
        let mut old_one = window(1, "Old Terminal", Some("org.example.Term"), false);
        old_one.focus_sequence = Some(10);
        let mut old_two = window(2, "Old Editor", Some("org.example.Editor"), false);
        old_two.focus_sequence = Some(5);
        session.open(
            &[old_one, old_two],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        assert_eq!(handles(&session), [1, 2]);
        assert_eq!(session.focus_history().len(), 2);

        // Provider disconnects and reconnects, allocating handles from 1 again.
        session.reset_provider_history();
        assert!(session.focus_history().is_empty());

        // New handle 1 is an unrelated window with no focus history yet; new
        // handle 2 has the fresh sequence 1 from the new provider connection.
        let new_one = window(1, "Unrelated Browser", Some("org.example.Browser"), false);
        let mut new_two = window(2, "Fresh Notes", Some("org.example.Notes"), false);
        new_two.focus_sequence = Some(1);
        session.open(
            &[new_one, new_two],
            options(SwitcherMode::AllWindows),
            availability(),
        );
        assert_eq!(
            handles(&session),
            [2, 1],
            "the reconnected provider's sequence 1 must outrank an unrelated window that reused handle 1"
        );
        assert_eq!(
            session
                .focus_history()
                .app_sequence(Some("org.example.Term")),
            None,
            "stale app_id records from the previous provider must not survive reset"
        );
    }
}
