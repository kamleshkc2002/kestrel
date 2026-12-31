use super::{
    WindowBackend, WindowError, WindowErrorKind, WindowHandle, WindowInfo, WindowProvider,
    WindowProviderMode, bounded_text,
    event_loop::{self, RequestSender},
};
use std::{
    sync::mpsc,
    thread::{self, JoinHandle},
    time::Duration,
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, event_created_child,
    protocol::{wl_registry, wl_seat},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1, zwlr_foreign_toplevel_manager_v1,
};

const WLR_BACKEND_LABEL: &str = "wlroots foreign toplevel";
const PROVIDER_READY_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_PROTOCOL_STATE_BYTES: usize = 4;
const ACTIVE_STATE: u32 = 2;
const MINIMIZED_STATE: u32 = 1;
const FULLSCREEN_STATE: u32 = 3;

struct Entry {
    proxy: Option<zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1>,
    handle: WindowHandle,
    title: String,
    app_id: Option<String>,
    active: bool,
    minimized: bool,
    fullscreen: bool,
    focus_sequence: Option<u64>,
    closed: bool,
}

struct Data {
    manager: Option<zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1>,
    seat: Option<wl_seat::WlSeat>,
    entries: Vec<Entry>,
    next: u64,
    next_focus_sequence: u64,
    app_id_only: bool,
}

impl Default for Data {
    fn default() -> Self {
        Self {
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

/// Wayland foreign-toplevel provider for wlroots compositors.
pub struct WlrProvider {
    requests: RequestSender<Request>,
    thread: Option<JoinHandle<()>>,
}

impl WlrProvider {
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
                let mut data = Data {
                    app_id_only,
                    ..Data::default()
                };
                connection.display().get_registry(&queue_handle, ());
                let _ = queue.roundtrip(&mut data);
                let ready = data.manager.is_some() && data.seat.is_some();
                let _ = ready_sender.send(ready);
                if !ready {
                    return;
                }
                let _ = event_loop::run(
                    &mut queue,
                    &mut data,
                    &receiver,
                    &wake,
                    |queue, data, request| {
                        match request {
                            Request::Snapshot(reply) => {
                                let _ = reply.send(Ok(snapshot(data)));
                            }
                            Request::ActiveAppId(reply) => {
                                let result = queue
                                    .roundtrip(data)
                                    .map_err(|error| {
                                        WindowError::new(
                                            WindowErrorKind::Disconnected,
                                            format!("Wayland roundtrip failed: {error}"),
                                        )
                                    })
                                    .map(|_| active_app_id(data));
                                let _ = reply.send(result);
                            }
                            Request::Activate(handle, reply) => {
                                let _ = reply.send(request_action(data, handle, true));
                            }
                            Request::Minimize(handle, reply) => {
                                let mut result = request_action(data, handle, false);
                                if result.is_ok() {
                                    result = queue
                                        .roundtrip(data)
                                        .map_err(|error| {
                                            WindowError::new(
                                                WindowErrorKind::Disconnected,
                                                format!("Wayland roundtrip failed: {error}"),
                                            )
                                        })
                                        .and_then(|_| {
                                            minimize_outcome(
                                                data.entries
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
            return Err(WindowError::new(
                WindowErrorKind::Unsupported,
                "wlr foreign toplevel manager or wl_seat was not advertised",
            ));
        }
        Ok(Self {
            requests,
            thread: Some(worker_thread),
        })
    }
}

fn snapshot(data: &Data) -> Vec<WindowInfo> {
    data.entries
        .iter()
        .filter(|entry| !entry.closed)
        .take(super::MAX_WINDOWS)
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

fn active_app_id(data: &Data) -> Option<String> {
    data.entries
        .iter()
        .find(|entry| !entry.closed && entry.active)
        .and_then(|entry| entry.app_id.clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToplevelRequest {
    Unminimize,
    Activate,
    Minimize,
}

/// The requests for activating or minimizing a window. Restoring a minimized
/// window unminimizes it before activating it.
fn toplevel_requests(activate: bool, minimized: bool) -> Vec<ToplevelRequest> {
    if activate {
        if minimized {
            vec![ToplevelRequest::Unminimize, ToplevelRequest::Activate]
        } else {
            vec![ToplevelRequest::Activate]
        }
    } else {
        vec![ToplevelRequest::Minimize]
    }
}

fn request_action(data: &Data, handle: WindowHandle, activate: bool) -> Result<(), WindowError> {
    let entry = data
        .entries
        .iter()
        .find(|entry| entry.handle == handle && !entry.closed)
        .ok_or_else(|| {
            WindowError::new(WindowErrorKind::NotFound, "window handle was not found")
        })?;
    let seat = data
        .seat
        .as_ref()
        .ok_or_else(|| WindowError::unsupported("wlr activation requires wl_seat"))?;
    let proxy = entry
        .proxy
        .as_ref()
        .expect("live foreign toplevel entries have proxies");
    for request in toplevel_requests(activate, entry.minimized) {
        match request {
            ToplevelRequest::Unminimize => proxy.unset_minimized(),
            ToplevelRequest::Activate => proxy.activate(seat),
            ToplevelRequest::Minimize => proxy.set_minimized(),
        }
    }
    proxy.version();
    Ok(())
}

/// Applies a wlroots toplevel state event and advances focus on activation.
fn apply_state(entry: &mut Entry, state: &[u8], next_focus_sequence: &mut u64) {
    let was_active = entry.active;
    entry.active = false;
    entry.minimized = false;
    entry.fullscreen = false;
    for state_value in state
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
            "{WLR_BACKEND_LABEL} did not minimize the window; the compositor ignores minimize requests"
        )))
    }
}

impl Drop for WlrProvider {
    fn drop(&mut self) {
        let _ = self.requests.send(Request::Stop);
        if let Some(worker_thread) = self.thread.take() {
            let _ = worker_thread.join();
        }
    }
}

impl WindowProvider for WlrProvider {
    fn backend(&self) -> WindowBackend {
        WindowBackend::WlrForeignToplevel
    }

    fn windows(&mut self) -> Result<Vec<WindowInfo>, WindowError> {
        let (sender, receiver) = mpsc::channel();
        self.requests
            .send(Request::Snapshot(sender))
            .map_err(|_| WindowError::disconnected("Wayland worker stopped"))?;
        receiver
            .recv()
            .map_err(|_| WindowError::disconnected("Wayland worker stopped"))?
    }

    fn active_app_id(&mut self) -> Result<Option<String>, WindowError> {
        let (sender, receiver) = mpsc::channel();
        self.requests
            .send(Request::ActiveAppId(sender))
            .map_err(|_| WindowError::disconnected("Wayland worker stopped"))?;
        receiver
            .recv()
            .map_err(|_| WindowError::disconnected("Wayland worker stopped"))?
    }

    fn activate(&mut self, handle: WindowHandle) -> Result<(), WindowError> {
        let (sender, receiver) = mpsc::channel();
        self.requests
            .send(Request::Activate(handle, sender))
            .map_err(|_| WindowError::disconnected("Wayland worker stopped"))?;
        receiver
            .recv()
            .map_err(|_| WindowError::disconnected("Wayland worker stopped"))?
    }

    fn minimize(&mut self, handle: WindowHandle) -> Result<(), WindowError> {
        let (sender, receiver) = mpsc::channel();
        self.requests
            .send(Request::Minimize(handle, sender))
            .map_err(|_| WindowError::disconnected("Wayland worker stopped"))?;
        receiver
            .recv()
            .map_err(|_| WindowError::disconnected("Wayland worker stopped"))?
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Data {
    fn event(
        data: &mut Self,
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
                "zwlr_foreign_toplevel_manager_v1" => {
                    data.manager = Some(registry.bind(name, version.min(3), queue, ()))
                }
                "wl_seat" if data.seat.is_none() => {
                    data.seat = Some(registry.bind(name, version.min(9), queue, ()))
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Data {
    fn event(
        _data: &mut Self,
        _seat: &wl_seat::WlSeat,
        _event: wl_seat::Event,
        _user_data: &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, ()> for Data {
    fn event(
        _data: &mut Self,
        _manager: &zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1,
        _event: zwlr_foreign_toplevel_manager_v1::Event,
        _user_data: &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(Data,zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1,[zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE=>(zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1,())]);
}

impl Dispatch<zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1, ()> for Data {
    fn event(
        data: &mut Self,
        proxy: &zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _user_data: &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
        let entry_index = data
            .entries
            .iter()
            .position(|entry| entry.proxy.as_ref() == Some(proxy));
        let entry_index = entry_index.unwrap_or_else(|| {
            let handle = WindowHandle(data.next);
            data.next += 1;
            data.entries.push(Entry {
                proxy: Some(proxy.clone()),
                handle,
                title: String::new(),
                app_id: None,
                active: false,
                minimized: false,
                fullscreen: false,
                focus_sequence: None,
                closed: false,
            });
            data.entries.len() - 1
        });
        let app_id_only = data.app_id_only;
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::Title { title } => {
                store_title(&mut data.entries[entry_index], app_id_only, &title)
            }
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                data.entries[entry_index].app_id = Some(bounded_text(&app_id))
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state: states } => {
                let Data {
                    entries,
                    next_focus_sequence,
                    ..
                } = data;
                apply_state(&mut entries[entry_index], &states, next_focus_sequence);
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                data.entries[entry_index].closed = true
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_entry(minimized: bool, closed: bool) -> Entry {
        Entry {
            proxy: None,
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
        let data = Data {
            manager: None,
            seat: None,
            entries: vec![inactive, active, closed],
            next: 4,
            next_focus_sequence: 0,
            app_id_only: false,
        };
        assert_eq!(active_app_id(&data), Some("org.example.Active".to_owned()));
        let data = Data {
            entries: Vec::new(),
            ..data
        };
        assert_eq!(active_app_id(&data), None, "no active window falls back");
    }

    #[test]
    fn app_id_only_mode_never_stores_a_title() {
        let mut entry = test_entry(false, false);
        entry.app_id = Some("org.example.Active".to_owned());
        entry.active = true;
        store_title(&mut entry, true, "a private window title");
        assert!(entry.title.is_empty(), "app-ID-only mode stores no titles");

        let state = Data {
            entries: vec![entry],
            app_id_only: true,
            ..Data::default()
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
        let data = Data {
            entries: vec![entry],
            next_focus_sequence: 4,
            ..Data::default()
        };
        let snapshot = snapshot(&data);
        assert_eq!(snapshot.len(), 1);
        assert!(snapshot[0].fullscreen);
        assert_eq!(snapshot[0].focus_sequence, Some(4));
    }

    #[test]
    fn activating_a_minimized_window_unminimizes_before_activating() {
        assert_eq!(
            toplevel_requests(true, true),
            [ToplevelRequest::Unminimize, ToplevelRequest::Activate]
        );
        assert_eq!(toplevel_requests(true, false), [ToplevelRequest::Activate]);
        assert_eq!(toplevel_requests(false, true), [ToplevelRequest::Minimize]);
    }
}
