use super::{
    MAX_WINDOWS, WindowBackend, WindowError, WindowErrorKind, WindowHandle, WindowInfo,
    WindowProvider, WindowProviderMode, bounded_text,
    event_loop::{self, RequestSender},
};
use cosmic_protocols::{
    toplevel_info::v1::client::{zcosmic_toplevel_handle_v1, zcosmic_toplevel_info_v1},
    toplevel_management::v1::client::zcosmic_toplevel_manager_v1,
};
use std::{
    sync::mpsc,
    thread::{self, JoinHandle},
    time::Duration,
};
use wayland_client::{
    Connection, Dispatch, QueueHandle, event_created_child,
    protocol::{wl_registry, wl_seat},
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1, ext_foreign_toplevel_list_v1,
};

const COSMIC_BACKEND_LABEL: &str = "COSMIC toplevel";
const PROVIDER_READY_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_PROTOCOL_STATE_BYTES: usize = 4;
const ACTIVE_STATE: u32 = 2;
const MINIMIZED_STATE: u32 = 1;
const FULLSCREEN_STATE: u32 = 3;

struct Entry {
    foreign: Option<ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1>,
    cosmic: Option<zcosmic_toplevel_handle_v1::ZcosmicToplevelHandleV1>,
    handle: WindowHandle,
    title: String,
    app_id: Option<String>,
    active: bool,
    minimized: bool,
    fullscreen: bool,
    focus_sequence: Option<u64>,
    closed: bool,
}

struct State {
    list: Option<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1>,
    info: Option<zcosmic_toplevel_info_v1::ZcosmicToplevelInfoV1>,
    manager: Option<zcosmic_toplevel_manager_v1::ZcosmicToplevelManagerV1>,
    seat: Option<wl_seat::WlSeat>,
    entries: Vec<Entry>,
    next: u64,
    next_focus_sequence: u64,
    app_id_only: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            list: None,
            info: None,
            manager: None,
            seat: None,
            entries: Vec::new(),
            next: 1,
            next_focus_sequence: 0,
            app_id_only: false,
        }
    }
}

enum Request {
    Snapshot(mpsc::Sender<Result<Vec<WindowInfo>, WindowError>>),
    ActiveAppId(mpsc::Sender<Result<Option<String>, WindowError>>),
    Activate(WindowHandle, mpsc::Sender<Result<(), WindowError>>),
    Minimize(WindowHandle, mpsc::Sender<Result<(), WindowError>>),
    Stop,
}

/// COSMIC toplevel-management provider.
pub struct CosmicProvider {
    requests: RequestSender<Request>,
    thread: Option<JoinHandle<()>>,
}

impl CosmicProvider {
    pub(super) fn new_with_mode(mode: WindowProviderMode) -> Result<Self, WindowError> {
        let connection = Connection::connect_to_env().map_err(|error| {
            WindowError::new(
                WindowErrorKind::Disconnected,
                format!("Wayland connection failed: {error}"),
            )
        })?;
        let (requests, receiver, wake) = RequestSender::channel().map_err(|error| {
            WindowError::new(
                WindowErrorKind::Disconnected,
                format!("the window wake descriptor could not be created: {error}"),
            )
        })?;
        let (ready_sender, ready_receiver) = mpsc::channel();
        let app_id_only = mode == WindowProviderMode::AppIdOnly;
        let worker_thread = thread::Builder::new()
            .name("kestrel-windows".into())
            .spawn(move || {
                let mut queue = connection.new_event_queue();
                let queue_handle = queue.handle();
                let mut state = State {
                    app_id_only,
                    ..State::default()
                };
                connection.display().get_registry(&queue_handle, ());
                let _ = queue.roundtrip(&mut state);
                let ready = state.info.is_some() && state.manager.is_some() && state.seat.is_some();
                let _ = ready_sender.send(ready);
                if !ready {
                    return;
                }
                let _ = event_loop::run(
                    &mut queue,
                    &mut state,
                    &receiver,
                    &wake,
                    |queue, state, request| {
                        match request {
                            Request::Snapshot(reply) => {
                                let _ = reply.send(Ok(snapshot(state)));
                            }
                            Request::ActiveAppId(reply) => {
                                let result = queue
                                    .roundtrip(state)
                                    .map_err(|error| {
                                        WindowError::new(
                                            WindowErrorKind::Disconnected,
                                            format!("Wayland roundtrip failed: {error}"),
                                        )
                                    })
                                    .map(|_| active_app_id(state));
                                let _ = reply.send(result);
                            }
                            Request::Activate(handle, reply) => {
                                let _ = reply.send(request_action(state, handle, true));
                            }
                            Request::Minimize(handle, reply) => {
                                let mut result = request_action(state, handle, false);
                                if result.is_ok() {
                                    result = queue
                                        .roundtrip(state)
                                        .map_err(|error| {
                                            WindowError::new(
                                                WindowErrorKind::Disconnected,
                                                format!("Wayland roundtrip failed: {error}"),
                                            )
                                        })
                                        .and_then(|_| {
                                            minimize_outcome(
                                                state
                                                    .entries
                                                    .iter()
                                                    .find(|entry| entry.handle == handle),
                                            )
                                        });
                                }
                                let _ = reply.send(result);
                            }
                            Request::Stop => return false,
                        }
                        true
                    },
                );
            })
            .map_err(|error| WindowError::new(WindowErrorKind::Disconnected, error.to_string()))?;
        if !ready_receiver
            .recv_timeout(PROVIDER_READY_TIMEOUT)
            .unwrap_or(false)
        {
            let _ = requests.send(Request::Stop);
            let _ = worker_thread.join();
            return Err(WindowError::unsupported(
                "COSMIC toplevel info, management, and wl_seat globals were not usable",
            ));
        }
        Ok(Self {
            requests,
            thread: Some(worker_thread),
        })
    }
}

impl Drop for CosmicProvider {
    fn drop(&mut self) {
        let _ = self.requests.send(Request::Stop);
        if let Some(worker_thread) = self.thread.take() {
            let _ = worker_thread.join();
        }
    }
}

impl WindowProvider for CosmicProvider {
    fn backend(&self) -> WindowBackend {
        WindowBackend::CosmicToplevel
    }

    fn windows(&mut self) -> Result<Vec<WindowInfo>, WindowError> {
        let (sender, receiver) = mpsc::channel();
        self.requests
            .send(Request::Snapshot(sender))
            .map_err(|_| WindowError::disconnected("COSMIC window worker stopped"))?;
        receiver
            .recv()
            .map_err(|_| WindowError::disconnected("COSMIC window worker stopped"))?
    }

    fn active_app_id(&mut self) -> Result<Option<String>, WindowError> {
        let (sender, receiver) = mpsc::channel();
        self.requests
            .send(Request::ActiveAppId(sender))
            .map_err(|_| WindowError::disconnected("COSMIC window worker stopped"))?;
        receiver
            .recv()
            .map_err(|_| WindowError::disconnected("COSMIC window worker stopped"))?
    }

    fn activate(&mut self, handle: WindowHandle) -> Result<(), WindowError> {
        let (sender, receiver) = mpsc::channel();
        self.requests
            .send(Request::Activate(handle, sender))
            .map_err(|_| WindowError::disconnected("COSMIC window worker stopped"))?;
        receiver
            .recv()
            .map_err(|_| WindowError::disconnected("COSMIC window worker stopped"))?
    }

    fn minimize(&mut self, handle: WindowHandle) -> Result<(), WindowError> {
        let (sender, receiver) = mpsc::channel();
        self.requests
            .send(Request::Minimize(handle, sender))
            .map_err(|_| WindowError::disconnected("COSMIC window worker stopped"))?;
        receiver
            .recv()
            .map_err(|_| WindowError::disconnected("COSMIC window worker stopped"))?
    }
}

fn snapshot(state: &State) -> Vec<WindowInfo> {
    state
        .entries
        .iter()
        .filter(|entry| !entry.closed)
        .take(MAX_WINDOWS)
        .map(|entry| WindowInfo {
            handle: entry.handle,
            title: entry.title.clone(),
            app_id: entry.app_id.clone(),
            active: entry.active,
            minimized: entry.minimized,
            fullscreen: entry.fullscreen,
            focus_sequence: entry.focus_sequence,
        })
        .collect()
}

fn store_title(entry: &mut Entry, app_id_only: bool, title: &str) {
    if !app_id_only {
        entry.title = bounded_text(title);
    }
}

fn active_app_id(state: &State) -> Option<String> {
    state
        .entries
        .iter()
        .find(|entry| !entry.closed && entry.active)
        .and_then(|entry| entry.app_id.clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManagementRequest {
    Unminimize,
    Activate,
    Minimize,
}

/// The management requests for activating or minimizing a window. Restoring
/// a minimized window unminimizes it before activating it.
fn management_requests(activate: bool, minimized: bool) -> Vec<ManagementRequest> {
    if activate {
        if minimized {
            vec![ManagementRequest::Unminimize, ManagementRequest::Activate]
        } else {
            vec![ManagementRequest::Activate]
        }
    } else {
        vec![ManagementRequest::Minimize]
    }
}

fn request_action(state: &State, handle: WindowHandle, activate: bool) -> Result<(), WindowError> {
    let entry = state
        .entries
        .iter()
        .find(|entry| entry.handle == handle && !entry.closed)
        .ok_or_else(|| {
            WindowError::new(WindowErrorKind::NotFound, "window handle was not found")
        })?;
    let manager = state
        .manager
        .as_ref()
        .ok_or_else(|| WindowError::unsupported("COSMIC toplevel management is unavailable"))?;
    let seat = state
        .seat
        .as_ref()
        .ok_or_else(|| WindowError::unsupported("COSMIC activation requires wl_seat"))?;
    let cosmic = entry
        .cosmic
        .as_ref()
        .ok_or_else(|| WindowError::new(WindowErrorKind::Backend, "COSMIC handle is not ready"))?;
    for request in management_requests(activate, entry.minimized) {
        match request {
            ManagementRequest::Unminimize => manager.unset_minimized(cosmic),
            ManagementRequest::Activate => manager.activate(cosmic, seat),
            ManagementRequest::Minimize => manager.set_minimized(cosmic),
        }
    }
    Ok(())
}

/// Applies a COSMIC toplevel state event and advances focus on activation.
fn apply_state(entry: &mut Entry, states: &[u8], next_focus_sequence: &mut u64) {
    let was_active = entry.active;
    entry.active = false;
    entry.minimized = false;
    entry.fullscreen = false;
    for state_value in states
        .as_chunks::<MAX_PROTOCOL_STATE_BYTES>()
        .0
        .iter()
        .map(|bytes| u32::from_ne_bytes(*bytes))
    {
        entry.active |= state_value == ACTIVE_STATE;
        entry.minimized |= state_value == MINIMIZED_STATE;
        entry.fullscreen |= state_value == FULLSCREEN_STATE;
    }
    if entry.active && !was_active {
        *next_focus_sequence = next_focus_sequence.saturating_add(1);
        entry.focus_sequence = Some(*next_focus_sequence);
    }
}

/// Confirms the compositor applied a minimize request.
fn minimize_outcome(entry: Option<&Entry>) -> Result<(), WindowError> {
    let entry = entry.filter(|entry| !entry.closed).ok_or_else(|| {
        WindowError::new(WindowErrorKind::NotFound, "window handle was not found")
    })?;
    if entry.minimized {
        Ok(())
    } else {
        Err(WindowError::unsupported(format!(
            "{COSMIC_BACKEND_LABEL} did not minimize the window; the compositor ignores minimize requests"
        )))
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _user_data: &(),
        _connection: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "ext_foreign_toplevel_list_v1" => {
                    state.list = Some(registry.bind(name, version.min(1), queue, ()))
                }
                "zcosmic_toplevel_info_v1" => {
                    state.info = Some(registry.bind(name, version.min(3), queue, ()))
                }
                "zcosmic_toplevel_manager_v1" => {
                    state.manager = Some(registry.bind(name, version.min(4), queue, ()))
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind(name, version.min(9), queue, ()))
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _state: &mut Self,
        _seat: &wl_seat::WlSeat,
        _event: wl_seat::Event,
        _user_data: &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, ()> for State {
    fn event(
        _state: &mut Self,
        _list: &ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1,
        _event: ext_foreign_toplevel_list_v1::Event,
        _user_data: &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(State, ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, [ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, ())]);
}

impl Dispatch<ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        foreign: &ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _user_data: &(),
        _connection: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let entry_index = state
            .entries
            .iter()
            .position(|entry| entry.foreign.as_ref() == Some(foreign));
        let entry_index = entry_index.unwrap_or_else(|| {
            let handle = WindowHandle(state.next);
            state.next += 1;
            state.entries.push(Entry {
                foreign: Some(foreign.clone()),
                cosmic: None,
                handle,
                title: String::new(),
                app_id: None,
                active: false,
                minimized: false,
                fullscreen: false,
                focus_sequence: None,
                closed: false,
            });
            state.entries.len() - 1
        });
        let app_id_only = state.app_id_only;
        let entry = &mut state.entries[entry_index];
        match event {
            ext_foreign_toplevel_handle_v1::Event::Title { title } => {
                store_title(entry, app_id_only, &title)
            }
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                entry.app_id = Some(bounded_text(&app_id))
            }
            ext_foreign_toplevel_handle_v1::Event::Closed => entry.closed = true,
            _ => {}
        }
        if entry.cosmic.is_none() {
            if let Some(info) = state.info.as_ref() {
                info.get_cosmic_toplevel(foreign, queue, ());
            }
        }
    }
}

impl Dispatch<zcosmic_toplevel_info_v1::ZcosmicToplevelInfoV1, ()> for State {
    fn event(
        _state: &mut Self,
        _info: &zcosmic_toplevel_info_v1::ZcosmicToplevelInfoV1,
        _event: zcosmic_toplevel_info_v1::Event,
        _user_data: &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(State, zcosmic_toplevel_info_v1::ZcosmicToplevelInfoV1, [zcosmic_toplevel_info_v1::REQ_GET_COSMIC_TOPLEVEL_OPCODE => (zcosmic_toplevel_handle_v1::ZcosmicToplevelHandleV1, ())]);
}

impl Dispatch<zcosmic_toplevel_manager_v1::ZcosmicToplevelManagerV1, ()> for State {
    fn event(
        _state: &mut Self,
        _manager: &zcosmic_toplevel_manager_v1::ZcosmicToplevelManagerV1,
        _event: zcosmic_toplevel_manager_v1::Event,
        _user_data: &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zcosmic_toplevel_handle_v1::ZcosmicToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        cosmic: &zcosmic_toplevel_handle_v1::ZcosmicToplevelHandleV1,
        event: zcosmic_toplevel_handle_v1::Event,
        _user_data: &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
        if let Some(entry) = state
            .entries
            .iter_mut()
            .find(|entry| entry.cosmic.is_none())
        {
            entry.cosmic = Some(cosmic.clone());
        }
        if let zcosmic_toplevel_handle_v1::Event::State { state: states } = event {
            let State {
                entries,
                next_focus_sequence,
                ..
            } = state;
            if let Some(entry) = entries
                .iter_mut()
                .find(|entry| entry.cosmic.as_ref() == Some(cosmic))
            {
                apply_state(entry, &states, next_focus_sequence);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_entry(minimized: bool, closed: bool) -> Entry {
        Entry {
            foreign: None,
            cosmic: None,
            handle: WindowHandle(1),
            title: String::new(),
            app_id: None,
            active: false,
            minimized,
            fullscreen: false,
            focus_sequence: None,
            closed,
        }
    }

    fn states(values: &[u32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect()
    }

    #[test]
    fn active_app_id_returns_only_the_activated_window() {
        let mut inactive = test_entry(true, false);
        inactive.app_id = Some("org.example.Inactive".to_owned());
        let mut active = test_entry(false, false);
        active.app_id = Some("org.example.Active".to_owned());
        active.active = true;
        let mut closed = test_entry(false, true);
        closed.app_id = Some("org.example.Closed".to_owned());
        closed.active = true;
        let state = State {
            list: None,
            info: None,
            manager: None,
            seat: None,
            entries: vec![inactive, active, closed],
            next: 4,
            next_focus_sequence: 0,
            app_id_only: false,
        };
        assert_eq!(active_app_id(&state), Some("org.example.Active".to_owned()));

        let state = State {
            entries: Vec::new(),
            ..state
        };
        assert_eq!(active_app_id(&state), None, "no active window falls back");
    }

    #[test]
    fn app_id_only_mode_never_stores_a_title() {
        let mut entry = test_entry(false, false);
        entry.app_id = Some("org.example.Active".to_owned());
        entry.active = true;
        store_title(&mut entry, true, "a private window title");
        assert!(entry.title.is_empty(), "app-ID-only mode stores no titles");

        let state = State {
            entries: vec![entry],
            app_id_only: true,
            ..State::default()
        };
        assert_eq!(active_app_id(&state), Some("org.example.Active".to_owned()));
    }

    #[test]
    fn minimize_outcome_accepts_honoured_request() {
        assert!(minimize_outcome(Some(&test_entry(true, false))).is_ok());
    }

    #[test]
    fn minimize_outcome_rejects_ignored_request() {
        let error = minimize_outcome(Some(&test_entry(false, false))).unwrap_err();
        assert_eq!(error.kind, WindowErrorKind::Unsupported);
    }

    #[test]
    fn minimize_outcome_reports_closed_window() {
        let error = minimize_outcome(Some(&test_entry(false, true))).unwrap_err();
        assert_eq!(error.kind, WindowErrorKind::NotFound);
        assert_eq!(
            minimize_outcome(None).unwrap_err().kind,
            WindowErrorKind::NotFound
        );
    }

    #[test]
    fn state_events_parse_fullscreen_and_advance_focus_on_activation() {
        let mut entry = test_entry(false, false);
        let mut next = 0;
        apply_state(
            &mut entry,
            &states(&[FULLSCREEN_STATE, ACTIVE_STATE]),
            &mut next,
        );
        assert!(entry.active && entry.fullscreen && !entry.minimized);
        assert_eq!(entry.focus_sequence, Some(1));

        apply_state(&mut entry, &states(&[ACTIVE_STATE]), &mut next);
        assert_eq!(
            entry.focus_sequence,
            Some(1),
            "same active state does not advance"
        );

        apply_state(&mut entry, &states(&[MINIMIZED_STATE]), &mut next);
        assert!(!entry.active && entry.minimized && !entry.fullscreen);
        assert_eq!(
            entry.focus_sequence,
            Some(1),
            "losing focus keeps the last sequence"
        );

        apply_state(&mut entry, &states(&[ACTIVE_STATE]), &mut next);
        assert_eq!(
            entry.focus_sequence,
            Some(2),
            "returning to active advances"
        );
    }

    #[test]
    fn snapshot_reports_fullscreen_and_focus_sequence() {
        let mut entry = test_entry(false, false);
        entry.title = "Game".to_owned();
        entry.fullscreen = true;
        entry.focus_sequence = Some(4);
        let state = State {
            entries: vec![entry],
            next_focus_sequence: 4,
            ..State::default()
        };
        let snapshot = snapshot(&state);
        assert_eq!(snapshot.len(), 1);
        assert!(snapshot[0].fullscreen);
        assert_eq!(snapshot[0].focus_sequence, Some(4));
    }

    #[test]
    fn activating_a_minimized_window_unminimizes_before_activating() {
        assert_eq!(
            management_requests(true, true),
            [ManagementRequest::Unminimize, ManagementRequest::Activate]
        );
        assert_eq!(
            management_requests(true, false),
            [ManagementRequest::Activate]
        );
        assert_eq!(
            management_requests(false, true),
            [ManagementRequest::Minimize]
        );
    }
}
