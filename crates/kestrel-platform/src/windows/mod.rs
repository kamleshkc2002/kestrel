//! Window discovery and bounded activation/minimization adapters.

mod cosmic;
mod event_loop;
mod ext;
mod wlr;

use std::{error::Error, fmt, sync::Arc};
use wayland_client::{Connection, Dispatch, QueueHandle, protocol::wl_registry};
use x11rb::{
    connection::Connection as _,
    protocol::xproto::{
        Atom, AtomEnum, ClientMessageData, ClientMessageEvent, ConnectionExt as _, EventMask,
        Window,
    },
    rust_connection::RustConnection,
};

const MAX_WINDOWS: usize = 256;

/// Window-management protocol selected for the current session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowBackend {
    /// X11 Extended Window Manager Hints.
    X11Ewmh,
    /// The wlroots foreign-toplevel protocol.
    WlrForeignToplevel,
    /// COSMIC toplevel management.
    CosmicToplevel,
    /// The read-only ext foreign-toplevel list protocol.
    ExtForeignToplevelList,
}

/// What a provider is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowProviderMode {
    /// The full command-bar window list, including titles.
    Full,
    /// Only the active window's application ID; title events are discarded.
    AppIdOnly,
}

impl WindowBackend {
    /// Returns the human-readable backend label.
    pub fn label(self) -> &'static str {
        match self {
            Self::X11Ewmh => "X11 EWMH",
            Self::WlrForeignToplevel => "wlroots foreign toplevel",
            Self::CosmicToplevel => "COSMIC toplevel",
            Self::ExtForeignToplevelList => "ext foreign toplevel list",
        }
    }

    /// Returns the value diagnostics report for this backend.
    pub fn evidence_value(self) -> &'static str {
        match self {
            Self::X11Ewmh => "x11-ewmh",
            Self::WlrForeignToplevel => "wlr-foreign-toplevel",
            Self::CosmicToplevel => "cosmic-toplevel",
            Self::ExtForeignToplevelList => "ext-foreign-toplevel-list",
        }
    }

    /// Restores the backend named by a capability report's evidence value.
    pub fn from_evidence_value(value: &str) -> Option<Self> {
        match value {
            "x11-ewmh" => Some(Self::X11Ewmh),
            "wlr-foreign-toplevel" => Some(Self::WlrForeignToplevel),
            "cosmic-toplevel" => Some(Self::CosmicToplevel),
            "ext-foreign-toplevel-list" => Some(Self::ExtForeignToplevelList),
            _ => None,
        }
    }

    /// Returns whether the backend can minimize windows.
    pub fn can_minimize(self) -> bool {
        !matches!(self, Self::ExtForeignToplevelList)
    }

    /// Returns whether the backend can activate windows.
    pub fn can_activate(self) -> bool {
        !matches!(self, Self::ExtForeignToplevelList)
    }

    /// Returns whether activating a minimized window restores it first.
    pub fn can_restore_minimized(self) -> bool {
        self.can_activate()
    }

    /// Returns whether the provider reports a window's workspace.
    pub fn supports_workspace_filter(self) -> bool {
        false
    }

    /// Returns whether the provider reports which display holds a window.
    pub fn supports_display_filter(self) -> bool {
        false
    }
}

/// Stable identifier for a window owned by a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowHandle(pub u64);

/// Snapshot of a discovered window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    /// Provider-owned window identifier.
    pub handle: WindowHandle,
    /// Current window title.
    pub title: String,
    /// Application identifier when available.
    pub app_id: Option<String>,
    /// Whether the window is active.
    pub active: bool,
    /// Whether the window is minimized.
    pub minimized: bool,
    /// Whether the window is fullscreen.
    pub fullscreen: bool,
    /// Monotonic focus sequence when the provider reports focus events.
    pub focus_sequence: Option<u64>,
}

/// Category of a window operation failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowErrorKind {
    /// The compositor or protocol cannot perform the operation.
    Unsupported,
    /// The requested window no longer exists.
    NotFound,
    /// The provider's session connection stopped working.
    Disconnected,
    /// The backend returned an operational failure.
    Backend,
}

/// Typed window-provider operation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowError {
    /// Failure category.
    pub kind: WindowErrorKind,
    /// Human-readable failure detail.
    pub message: String,
}

impl WindowError {
    fn new(kind: WindowErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    fn unsupported(message: impl Into<String>) -> Self {
        Self::new(WindowErrorKind::Unsupported, message)
    }

    fn disconnected(message: impl Into<String>) -> Self {
        Self::new(WindowErrorKind::Disconnected, message)
    }
}

impl fmt::Display for WindowError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for WindowError {}

/// Interface for discovering and controlling session windows.
pub trait WindowProvider: Send {
    /// Returns the protocol backing this provider.
    fn backend(&self) -> WindowBackend;
    /// Lists currently tracked windows.
    fn windows(&mut self) -> Result<Vec<WindowInfo>, WindowError>;
    /// Returns only the active window's application ID, never its title.
    ///
    /// Backends without an active-window state return `Ok(None)`. This path
    /// exists so a caller that only needs the paste target does not enumerate
    /// windows or read titles.
    fn active_app_id(&mut self) -> Result<Option<String>, WindowError>;
    /// Requests activation of a window.
    fn activate(&mut self, window: WindowHandle) -> Result<(), WindowError>;
    /// Requests minimization of a window.
    fn minimize(&mut self, window: WindowHandle) -> Result<(), WindowError>;
}

/// Explains why no window provider is available.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowProviderUnavailable {
    /// Summary of the unavailable capability.
    pub summary: String,
    /// User-facing remediation guidance.
    pub remediation: String,
}

impl fmt::Display for WindowProviderUnavailable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.summary, self.remediation)
    }
}

impl Error for WindowProviderUnavailable {}

/// Bounds compositor-provided strings before they cross the platform boundary.
fn bounded_text(value: &str) -> String {
    value.chars().take(MAX_WINDOWS).collect()
}

struct Globals {
    names: Vec<String>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Globals {
    fn event(
        globals: &mut Self,
        _registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _user_data: &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event {
            globals.names.push(interface);
        }
    }
}

fn wayland_globals() -> Result<Vec<String>, WindowProviderUnavailable> {
    let connection = Connection::connect_to_env().map_err(|error| WindowProviderUnavailable {
        summary: format!("Wayland compositor connection failed: {error}"),
        remediation: "The session compositor must expose a Wayland client connection.".into(),
    })?;
    let mut queue = connection.new_event_queue();
    let queue_handle = queue.handle();
    let mut globals = Globals { names: Vec::new() };
    connection.display().get_registry(&queue_handle, ());
    queue
        .roundtrip(&mut globals)
        .map_err(|error| WindowProviderUnavailable {
            summary: format!("Wayland registry failed: {error}"),
            remediation: "Restart the compositor session.".into(),
        })?;
    Ok(globals.names)
}

/// Discovers the best full window provider for the active graphical session.
pub fn discover_window_provider() -> Result<Box<dyn WindowProvider>, WindowProviderUnavailable> {
    discover_window_provider_with(WindowProviderMode::Full)
}

/// Discovers a provider that reads only the active window's application ID.
///
/// On COSMIC and wlroots the provider ignores title events, so the paste path
/// never holds window titles. The read-only ext list cannot report the active
/// window and is rejected here.
pub fn discover_active_app_id_provider()
-> Result<Box<dyn WindowProvider>, WindowProviderUnavailable> {
    discover_window_provider_with(WindowProviderMode::AppIdOnly)
}

fn discover_window_provider_with(
    mode: WindowProviderMode,
) -> Result<Box<dyn WindowProvider>, WindowProviderUnavailable> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let globals = wayland_globals()?;
        let has_global = |name: &str| globals.iter().any(|global| global == name);
        if has_global("zcosmic_toplevel_info_v1") && has_global("zcosmic_toplevel_manager_v1") {
            return cosmic::CosmicProvider::new_with_mode(mode)
                .map(|provider| Box::new(provider) as Box<dyn WindowProvider>)
                .map_err(|error| WindowProviderUnavailable {
                    summary: format!(
                        "COSMIC globals observed but provider failed: {}",
                        error.message
                    ),
                    remediation: "Check COSMIC toplevel protocol permissions.".into(),
                });
        }
        if has_global("zwlr_foreign_toplevel_manager_v1") {
            return wlr::WlrProvider::new_with_mode(mode)
                .map(|provider| Box::new(provider) as Box<dyn WindowProvider>)
                .map_err(|error| WindowProviderUnavailable {
                    summary: format!(
                        "wlroots global observed but provider failed: {}",
                        error.message
                    ),
                    remediation: "Check wl_seat and compositor protocol support.".into(),
                });
        }
        if has_global("ext_foreign_toplevel_list_v1") {
            if mode == WindowProviderMode::AppIdOnly {
                return Err(WindowProviderUnavailable {
                    summary: "This compositor offers only the read-only foreign-toplevel list, \
                              which does not report the active window."
                        .into(),
                    remediation: "Use COSMIC, a wlroots compositor, or an X11 session for \
                                  per-application paste shortcuts."
                        .into(),
                });
            }
            return ext::ExtProvider::new()
                .map(|provider| Box::new(provider) as Box<dyn WindowProvider>)
                .map_err(|error| WindowProviderUnavailable {
                    summary: format!(
                        "ext foreign toplevel global observed but provider failed: {}",
                        error.message
                    ),
                    remediation: "The compositor advertised the list but rejected the client."
                        .into(),
                });
        }
        return Err(no_wayland_window_list());
    }
    if std::env::var_os("DISPLAY").is_some() {
        return x11::X11Provider::connect()
            .map(|provider| Box::new(provider) as Box<dyn WindowProvider>)
            .map_err(x11_discovery_error);
    }
    Err(no_graphical_session())
}

fn no_wayland_window_list() -> WindowProviderUnavailable {
    WindowProviderUnavailable {
        summary: "No supported Wayland window-list global observed (COSMIC info + management, \
                  wlroots manager, ext foreign list)."
            .into(),
        remediation: "GNOME Shell exposes no window list to ordinary applications; use a \
                      compositor extension or X11 session."
            .into(),
    }
}

fn no_graphical_session() -> WindowProviderUnavailable {
    WindowProviderUnavailable {
        summary: "No WAYLAND_DISPLAY or DISPLAY observed".into(),
        remediation: "Start a graphical session.".into(),
    }
}

fn x11_discovery_error(error: WindowError) -> WindowProviderUnavailable {
    WindowProviderUnavailable {
        summary: error.message,
        remediation: "The window manager must advertise _NET_CLIENT_LIST in _NET_SUPPORTED.".into(),
    }
}

/// Reports which window backend the session exposes without keeping a connection.
///
/// It inspects the Wayland registry once or checks the X11 EWMH support atom
/// and drops the connection, so capability probes add no long-lived resources.
pub fn probe_window_backend() -> Result<WindowBackend, WindowProviderUnavailable> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let globals = wayland_globals()?;
        let has_global = |name: &str| globals.iter().any(|global| global == name);
        if has_global("zcosmic_toplevel_info_v1") && has_global("zcosmic_toplevel_manager_v1") {
            return Ok(WindowBackend::CosmicToplevel);
        }
        if has_global("zwlr_foreign_toplevel_manager_v1") {
            return Ok(WindowBackend::WlrForeignToplevel);
        }
        if has_global("ext_foreign_toplevel_list_v1") {
            return Ok(WindowBackend::ExtForeignToplevelList);
        }
        return Err(no_wayland_window_list());
    }
    if std::env::var_os("DISPLAY").is_some() {
        return x11::X11Provider::connect()
            .map(|_| WindowBackend::X11Ewmh)
            .map_err(x11_discovery_error);
    }
    Err(no_graphical_session())
}

mod x11 {
    use super::*;

    const X11_PROPERTY_WORD_LIMIT: u32 = 4096;
    const X11_SUPPORTED_WORD_LIMIT: u32 = 1024;
    const X11_WORD_BYTES: usize = 4;
    const X11_CLIENT_MESSAGE_RESPONSE_TYPE: u8 = 33;
    const X11_CLIENT_MESSAGE_FORMAT: u8 = 32;
    const X11_ACTIVE_SOURCE: u32 = 2;
    const X11_MINIMIZE_SOURCE: u32 = 3;
    const X11_ACTIVE_DATA: [u32; 5] = [X11_ACTIVE_SOURCE, 0, 0, 0, 0];
    const X11_MINIMIZE_DATA: [u32; 5] = [X11_MINIMIZE_SOURCE, 0, 0, 0, 0];
    const X11_STATE_REMOVE: u32 = 0;
    const X11_STATE_SOURCE: u32 = 2;

    pub struct X11Provider {
        connection: Arc<RustConnection>,
        root: Window,
        atoms: Atoms,
        focus: FocusTracker,
    }

    /// Monotonic focus history tracked from observed active-window changes.
    #[derive(Debug, Default)]
    pub(super) struct FocusTracker {
        last_active: Window,
        sequence: u64,
        history: std::collections::HashMap<Window, u64>,
    }

    impl FocusTracker {
        pub(super) fn observe(&mut self, active: Window) {
            if active == self.last_active {
                return;
            }
            self.last_active = active;
            if active != 0 {
                self.sequence = self.sequence.saturating_add(1);
                self.history.insert(active, self.sequence);
            }
        }

        pub(super) fn sequence_for(&self, window: Window, active: Window) -> Option<u64> {
            if window == active && self.sequence > 0 {
                Some(self.sequence)
            } else {
                self.history.get(&window).copied()
            }
        }

        fn retain(&mut self, windows: &[Window]) {
            self.history.retain(|window, _| windows.contains(window));
        }
    }

    struct Atoms {
        supported: Atom,
        client_list: Atom,
        wm_name: Atom,
        wm_class: Atom,
        active: Atom,
        state: Atom,
        hidden: Atom,
        utf8: Atom,
        net_active: Atom,
        wm_change_state: Atom,
        fullscreen: Atom,
    }

    fn atom<C: x11rb::connection::Connection>(
        connection: &C,
        name: &[u8],
    ) -> Result<Atom, WindowError> {
        connection
            .intern_atom(false, name)
            .map_err(|error| WindowError::new(WindowErrorKind::Backend, error.to_string()))?
            .reply()
            .map(|reply| reply.atom)
            .map_err(|error| WindowError::new(WindowErrorKind::Backend, error.to_string()))
    }

    /// The instance part of `WM_CLASS`, which is the app ID paste rules match.
    pub(super) fn wm_class_app_id(value: &[u8]) -> Option<String> {
        value
            .split(|byte| *byte == 0)
            .next()
            .map(|class_name| String::from_utf8_lossy(class_name).into_owned())
            .filter(|class_name| !class_name.is_empty())
    }

    impl X11Provider {
        pub fn connect() -> Result<Self, WindowError> {
            let (connection, _screen) = RustConnection::connect(None).map_err(|error| {
                WindowError::new(WindowErrorKind::Disconnected, error.to_string())
            })?;
            let root = connection
                .setup()
                .roots
                .first()
                .ok_or_else(|| WindowError::new(WindowErrorKind::Backend, "X11 has no screen"))?
                .root;
            let atoms = Atoms {
                supported: atom(&connection, b"_NET_SUPPORTED")?,
                client_list: atom(&connection, b"_NET_CLIENT_LIST")?,
                wm_name: atom(&connection, b"_NET_WM_NAME")?,
                wm_class: atom(&connection, b"WM_CLASS")?,
                active: atom(&connection, b"_NET_ACTIVE_WINDOW")?,
                state: atom(&connection, b"_NET_WM_STATE")?,
                hidden: atom(&connection, b"_NET_WM_STATE_HIDDEN")?,
                utf8: atom(&connection, b"UTF8_STRING")?,
                net_active: atom(&connection, b"_NET_ACTIVE_WINDOW")?,
                wm_change_state: atom(&connection, b"WM_CHANGE_STATE")?,
                fullscreen: atom(&connection, b"_NET_WM_STATE_FULLSCREEN")?,
            };
            let supported = connection
                .get_property(
                    false,
                    root,
                    AtomEnum::ATOM,
                    atoms.supported,
                    0,
                    X11_SUPPORTED_WORD_LIMIT,
                )
                .map_err(|error| WindowError::new(WindowErrorKind::Backend, error.to_string()))?
                .reply()
                .map_err(|error| WindowError::new(WindowErrorKind::Backend, error.to_string()))?;
            let advertises_client_list = supported
                .value
                .as_chunks::<X11_WORD_BYTES>()
                .0
                .iter()
                .any(|bytes| u32::from_ne_bytes(*bytes) == atoms.client_list);
            if !advertises_client_list {
                return Err(WindowError::unsupported(
                    "_NET_CLIENT_LIST is absent from _NET_SUPPORTED",
                ));
            }
            let mut focus = FocusTracker::default();
            focus.observe(active_window(&connection, root, atoms.active));
            Ok(Self {
                connection: Arc::new(connection),
                root,
                atoms,
                focus,
            })
        }

        fn property(&self, window: Window, property: Atom, atom_type: Atom) -> Option<Vec<u8>> {
            self.connection
                .get_property(
                    false,
                    window,
                    property,
                    atom_type,
                    0,
                    X11_PROPERTY_WORD_LIMIT,
                )
                .ok()?
                .reply()
                .ok()
                .map(|reply| reply.value)
        }

        fn list(&self) -> Vec<Window> {
            self.property(self.root, self.atoms.client_list, AtomEnum::WINDOW.into())
                .unwrap_or_default()
                .as_chunks::<X11_WORD_BYTES>()
                .0
                .iter()
                .map(|bytes| u32::from_ne_bytes(*bytes))
                .collect()
        }

        fn active_window(&self) -> Window {
            active_window(&self.connection, self.root, self.atoms.active)
        }

        fn has_state(&self, window: Window, state: Atom) -> bool {
            self.property(window, self.atoms.state, AtomEnum::ATOM.into())
                .is_some_and(|value| state_contains_atom(&value, state))
        }

        fn title(&self, window: Window) -> String {
            self.property(window, self.atoms.wm_name, self.atoms.utf8)
                .or_else(|| {
                    self.property(window, AtomEnum::WM_NAME.into(), AtomEnum::STRING.into())
                })
                .map(|value| {
                    String::from_utf8_lossy(&value)
                        .trim_end_matches('\0')
                        .to_string()
                })
                .map(|title| bounded_text(&title))
                .unwrap_or_default()
        }

        fn app_id(&self, window: Window) -> Option<String> {
            self.property(window, self.atoms.wm_class, AtomEnum::STRING.into())
                .and_then(|value| wm_class_app_id(&value))
        }

        fn info(&self, window: Window, active_window: Window) -> WindowInfo {
            let app_id = self.app_id(window);
            WindowInfo {
                handle: WindowHandle(window as u64),
                title: self.title(window),
                app_id,
                active: window == active_window,
                minimized: self.has_state(window, self.atoms.hidden),
                fullscreen: self.has_state(window, self.atoms.fullscreen),
                focus_sequence: self.focus.sequence_for(window, active_window),
            }
        }
    }

    /// Reads `_NET_ACTIVE_WINDOW` from the root window.
    fn active_window(connection: &RustConnection, root: Window, active: Atom) -> Window {
        connection
            .get_property(false, root, active, AtomEnum::WINDOW, 0, 1)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| {
                reply
                    .value
                    .get(..X11_WORD_BYTES)
                    .map(|bytes| u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            })
            .unwrap_or(0)
    }

    /// Whether an `_NET_WM_STATE` atom list contains `state`.
    pub(super) fn state_contains_atom(value: &[u8], state: Atom) -> bool {
        value
            .as_chunks::<X11_WORD_BYTES>()
            .0
            .iter()
            .any(|bytes| u32::from_ne_bytes(*bytes) == state)
    }

    /// The `_NET_WM_STATE` removal payload for `_NET_WM_STATE_HIDDEN`.
    pub(super) fn state_removal_data(hidden: Atom) -> [u32; 5] {
        [X11_STATE_REMOVE, hidden, 0, X11_STATE_SOURCE, 0]
    }

    impl WindowProvider for X11Provider {
        fn backend(&self) -> WindowBackend {
            WindowBackend::X11Ewmh
        }

        fn windows(&mut self) -> Result<Vec<WindowInfo>, WindowError> {
            let list = self.list();
            let active_window = self.active_window();
            self.focus.observe(active_window);
            self.focus.retain(&list);
            Ok(list
                .into_iter()
                .take(MAX_WINDOWS)
                .map(|window| self.info(window, active_window))
                .collect())
        }

        fn active_app_id(&mut self) -> Result<Option<String>, WindowError> {
            let active_window = self.active_window();
            self.focus.observe(active_window);
            if active_window == 0 {
                return Ok(None);
            }
            Ok(self.app_id(active_window))
        }

        fn activate(&mut self, window: WindowHandle) -> Result<(), WindowError> {
            let minimized = self.has_state(window.0 as u32, self.atoms.hidden);
            let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
            if minimized {
                let message = ClientMessageEvent {
                    response_type: X11_CLIENT_MESSAGE_RESPONSE_TYPE,
                    format: X11_CLIENT_MESSAGE_FORMAT,
                    sequence: 0,
                    window: window.0 as u32,
                    type_: self.atoms.state,
                    data: ClientMessageData::from(state_removal_data(self.atoms.hidden)),
                };
                self.connection
                    .send_event(false, self.root, mask, message)
                    .map_err(|error| {
                        WindowError::new(WindowErrorKind::Backend, error.to_string())
                    })?;
            }
            let message = ClientMessageEvent {
                response_type: X11_CLIENT_MESSAGE_RESPONSE_TYPE,
                format: X11_CLIENT_MESSAGE_FORMAT,
                sequence: 0,
                window: window.0 as u32,
                type_: self.atoms.net_active,
                data: ClientMessageData::from(X11_ACTIVE_DATA),
            };
            self.connection
                .send_event(false, self.root, mask, message)
                .map_err(|error| WindowError::new(WindowErrorKind::Backend, error.to_string()))?;
            self.connection
                .flush()
                .map_err(|error| WindowError::new(WindowErrorKind::Disconnected, error.to_string()))
        }

        fn minimize(&mut self, window: WindowHandle) -> Result<(), WindowError> {
            let message = ClientMessageEvent {
                response_type: X11_CLIENT_MESSAGE_RESPONSE_TYPE,
                format: X11_CLIENT_MESSAGE_FORMAT,
                sequence: 0,
                window: window.0 as u32,
                type_: self.atoms.wm_change_state,
                data: ClientMessageData::from(X11_MINIMIZE_DATA),
            };
            self.connection
                .send_event(
                    false,
                    self.root,
                    EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                    message,
                )
                .map_err(|error| WindowError::new(WindowErrorKind::Backend, error.to_string()))?;
            self.connection
                .flush()
                .map_err(|error| WindowError::new(WindowErrorKind::Disconnected, error.to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_bounded_on_char_boundaries() {
        assert_eq!(bounded_text(&"é".repeat(300)).chars().count(), MAX_WINDOWS);
    }

    #[test]
    fn x11_reads_only_the_wm_class_instance_for_the_app_id() {
        assert_eq!(
            x11::wm_class_app_id(b"kitty\0Kitty\0"),
            Some("kitty".to_owned())
        );
        assert_eq!(
            x11::wm_class_app_id(b"kestrel\0Kestrel\0"),
            Some("kestrel".to_owned())
        );
        assert_eq!(x11::wm_class_app_id(b"\0Kitty\0"), None);
        assert_eq!(x11::wm_class_app_id(b""), None);
    }

    #[test]
    fn x11_state_lists_parse_hidden_and_fullscreen_atoms() {
        let hidden = 31_u32;
        let fullscreen = 47_u32;
        let mut value = hidden.to_ne_bytes().to_vec();
        value.extend_from_slice(&fullscreen.to_ne_bytes());
        assert!(x11::state_contains_atom(&value, hidden));
        assert!(x11::state_contains_atom(&value, fullscreen));
        assert!(!x11::state_contains_atom(&value, 99));
        assert!(!x11::state_contains_atom(&[], hidden));
        assert_eq!(
            x11::state_removal_data(31),
            [0, 31, 0, 2, 0],
            "the payload removes _NET_WM_STATE_HIDDEN with a pager source"
        );
    }

    #[test]
    fn x11_focus_sequence_advances_only_on_active_window_changes() {
        let mut focus = x11::FocusTracker::default();
        focus.observe(0);
        assert_eq!(focus.sequence_for(10, 0), None);
        focus.observe(10);
        assert_eq!(focus.sequence_for(10, 10), Some(1));
        focus.observe(10);
        assert_eq!(
            focus.sequence_for(10, 10),
            Some(1),
            "same active is no transition"
        );
        focus.observe(20);
        assert_eq!(focus.sequence_for(20, 20), Some(2));
        assert_eq!(
            focus.sequence_for(10, 20),
            Some(1),
            "history keeps earlier focus"
        );
        focus.observe(0);
        focus.observe(10);
        assert_eq!(
            focus.sequence_for(10, 10),
            Some(3),
            "returning to focus advances"
        );
    }

    #[test]
    fn backend_capabilities_report_filters_and_restore_honestly() {
        for backend in [
            WindowBackend::X11Ewmh,
            WindowBackend::WlrForeignToplevel,
            WindowBackend::CosmicToplevel,
            WindowBackend::ExtForeignToplevelList,
        ] {
            assert!(!backend.supports_workspace_filter());
            assert!(!backend.supports_display_filter());
            assert_eq!(backend.can_restore_minimized(), backend.can_activate());
        }
        assert!(WindowBackend::CosmicToplevel.can_restore_minimized());
        assert!(!WindowBackend::ExtForeignToplevelList.can_restore_minimized());
    }
}
