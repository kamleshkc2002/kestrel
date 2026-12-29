//! Keyboard layout change sources: Sway-compatible IPC, KDE's session-bus
//! keyboard interface, and X11 XKB state notifications.

use std::{
    env,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use kestrel_core::{CapabilityEvidence, CapabilityReport, CapabilityStatus};
use serde::Deserialize;
use x11rb::{
    connection::{Connection as _, RequestConnection as _},
    protocol::{
        Event,
        xkb::{self, ConnectionExt as _},
        xproto::{AtomEnum, ConnectionExt as _},
    },
    rust_connection::RustConnection,
};
use zbus::{
    MatchRule,
    blocking::{Connection, MessageIterator, Proxy, connection::Builder as BusConnectionBuilder},
    message::Type as MessageType,
    names::BusName,
};

use crate::clipboard::ChangeWatchCancel;

/// Stable identifier for the status overlay's keyboard layout module.
pub const FEATURE_ID: &str = "overlay.keyboard_layout";

const SWAY_IPC_MAGIC: &[u8; 6] = b"i3-ipc";
const SWAY_MSG_SUBSCRIBE: u32 = 2;
const SWAY_MSG_GET_INPUTS: u32 = 100;
const SWAY_EVENT_BIT: u32 = 1 << 31;
const MAX_IPC_PAYLOAD: usize = 1 << 20;

const KDE_DESTINATION: &str = "org.kde.keyboard";
const KDE_PATH: &str = "/Layouts";
const KDE_INTERFACE: &str = "org.kde.KeyboardLayouts";

const MAX_VARIANT_CHARS: usize = 12;
const XKB_RULES_NAMES_ATOM: &[u8] = b"_XKB_RULES_NAMES";
const XKB_PROPERTY_WORDS: u32 = 1024;

/// One layout observation from a source: the initial layout or a later change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardLayoutObservation {
    pub short_name: String,
    /// True for the layout read at startup; false for each later change.
    pub initial: bool,
}

/// A blocking, event-driven source of keyboard layout observations.
pub trait KeyboardLayoutSource: Send + 'static {
    /// Runs until cancelled or the source ends, calling `changed` with the
    /// initial layout and each change. Returns `true` when `changed` asked to
    /// stop or the source was cancelled, and `false` when it could not
    /// subscribe or the stream ended.
    fn run(&mut self, changed: &mut dyn FnMut(KeyboardLayoutObservation) -> bool) -> bool;

    /// Interrupts a blocked [`KeyboardLayoutSource::run`].
    fn cancel_handle(&self) -> ChangeWatchCancel;
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BackendEndpoint {
    Sway { socket: PathBuf },
    Kde { address: String },
    X11 { display: String },
}

/// The observed source and its capability report.
pub struct KeyboardLayoutDetection {
    capability: CapabilityReport,
    endpoint: Option<BackendEndpoint>,
}

impl KeyboardLayoutDetection {
    /// Reads session evidence and probes each source in order without changing
    /// anything.
    pub fn detect() -> Self {
        Self::detect_in(&DetectionEnvironment::from_env())
    }

    /// Probes each source in `environment` in order without changing anything.
    pub fn detect_in(environment: &DetectionEnvironment) -> Self {
        detect_with(environment)
    }

    pub fn capability(&self) -> CapabilityReport {
        self.capability.clone()
    }

    /// Builds the source selected by detection, if any.
    pub fn into_source(self) -> Option<Box<dyn KeyboardLayoutSource>> {
        match self.endpoint? {
            BackendEndpoint::Sway { socket } => {
                Some(Box::new(SwayKeyboardLayoutSource::new(socket)))
            }
            BackendEndpoint::Kde { address } => {
                Some(Box::new(KdeKeyboardLayoutSource::new(address)))
            }
            BackendEndpoint::X11 { display } => {
                Some(Box::new(X11KeyboardLayoutSource::new(display)))
            }
        }
    }
}

pub struct DetectionEnvironment {
    sway_socket: Option<PathBuf>,
    session_bus_address: Option<String>,
    x11_display: Option<String>,
    x11_session: bool,
    wayland: bool,
}

impl DetectionEnvironment {
    /// An environment with only a Sway IPC socket configured.
    pub fn from_sway_socket(socket: PathBuf) -> Self {
        Self {
            sway_socket: Some(socket),
            session_bus_address: None,
            x11_display: None,
            x11_session: false,
            wayland: false,
        }
    }

    fn from_env() -> Self {
        let session_type = env::var("XDG_SESSION_TYPE").ok();
        let wayland = env::var_os("WAYLAND_DISPLAY").is_some()
            || session_type
                .as_deref()
                .is_some_and(|session| session.eq_ignore_ascii_case("wayland"));
        let x11_display = env::var("DISPLAY")
            .ok()
            .filter(|display| !display.trim().is_empty());
        let x11_session = x11_display.is_some()
            && !wayland
            && session_type
                .as_deref()
                .is_none_or(|session| session.eq_ignore_ascii_case("x11"));
        let session_bus_address = env::var("DBUS_SESSION_BUS_ADDRESS")
            .ok()
            .filter(|address| !address.trim().is_empty())
            .or_else(|| {
                env::var_os("XDG_RUNTIME_DIR")
                    .map(|directory| format!("unix:path={}/bus", Path::new(&directory).display()))
            });
        Self {
            sway_socket: env::var_os("SWAYSOCK").map(PathBuf::from),
            session_bus_address,
            x11_display,
            x11_session,
            wayland,
        }
    }
}

#[derive(Debug)]
struct ProbeFailure {
    evidence: &'static str,
    why: &'static str,
}

fn detect_with(environment: &DetectionEnvironment) -> KeyboardLayoutDetection {
    let mut evidence = Vec::new();
    let mut alternatives = Vec::new();
    let mut failures = Vec::new();

    if let Some(socket) = &environment.sway_socket {
        match probe_sway(socket) {
            Ok(info) => {
                evidence.push(CapabilityEvidence::new("sway_ipc", "connected"));
                evidence.push(CapabilityEvidence::new(
                    "keyboard_devices",
                    info.keyboards.to_string(),
                ));
                evidence.push(CapabilityEvidence::new("layouts", info.layouts.to_string()));
                evidence.push(CapabilityEvidence::new("source", "sway_ipc"));
                let report = CapabilityReport::new(
                    FEATURE_ID,
                    CapabilityStatus::Supported,
                    "Sway IPC reports keyboard layout changes.",
                )
                .with_selected_backend("Sway IPC");
                return KeyboardLayoutDetection {
                    capability: finish_report(report, evidence, alternatives),
                    endpoint: Some(BackendEndpoint::Sway {
                        socket: socket.clone(),
                    }),
                };
            }
            Err(failure) => {
                evidence.push(CapabilityEvidence::new("sway_ipc", failure.evidence));
                alternatives.push(format!("Sway IPC: {}", failure.why));
                failures.push(failure.why);
            }
        }
    } else {
        evidence.push(CapabilityEvidence::new("sway_ipc", "not-configured"));
        alternatives.push("Sway IPC: no socket was configured".to_owned());
    }

    if let Some(address) = &environment.session_bus_address {
        match probe_kde(address) {
            Ok(layouts) => {
                evidence.push(CapabilityEvidence::new("kde_keyboard", "connected"));
                evidence.push(CapabilityEvidence::new("layouts", layouts.to_string()));
                evidence.push(CapabilityEvidence::new("source", "kde_keyboard"));
                let report = CapabilityReport::new(
                    FEATURE_ID,
                    CapabilityStatus::Supported,
                    "The KDE keyboard service reports keyboard layout changes.",
                )
                .with_selected_backend("KDE keyboard D-Bus");
                return KeyboardLayoutDetection {
                    capability: finish_report(report, evidence, alternatives),
                    endpoint: Some(BackendEndpoint::Kde {
                        address: address.clone(),
                    }),
                };
            }
            Err(failure) => {
                evidence.push(CapabilityEvidence::new("kde_keyboard", failure.evidence));
                alternatives.push(format!("KDE keyboard D-Bus: {}", failure.why));
                failures.push(failure.why);
            }
        }
    } else {
        evidence.push(CapabilityEvidence::new("kde_keyboard", "no-session-bus"));
        alternatives.push("KDE keyboard D-Bus: no session bus was found".to_owned());
    }

    if environment.x11_session {
        let Some(display) = &environment.x11_display else {
            evidence.push(CapabilityEvidence::new("x11_xkb", "no-display"));
            failures.push("X11 has no display");
            return unavailable_detection(environment, evidence, alternatives, failures);
        };
        match probe_x11(display) {
            Ok(layouts) => {
                evidence.push(CapabilityEvidence::new("x11_xkb", "connected"));
                evidence.push(CapabilityEvidence::new("layouts", layouts.to_string()));
                evidence.push(CapabilityEvidence::new("source", "x11_xkb"));
                let report = CapabilityReport::new(
                    FEATURE_ID,
                    CapabilityStatus::Supported,
                    "X11 XKB reports keyboard layout changes.",
                )
                .with_selected_backend("X11 XKB");
                return KeyboardLayoutDetection {
                    capability: finish_report(report, evidence, alternatives),
                    endpoint: Some(BackendEndpoint::X11 {
                        display: display.clone(),
                    }),
                };
            }
            Err(failure) => {
                evidence.push(CapabilityEvidence::new("x11_xkb", failure.evidence));
                alternatives.push(format!("X11 XKB: {}", failure.why));
                failures.push(failure.why);
            }
        }
    } else {
        evidence.push(CapabilityEvidence::new("x11_xkb", "not-x11-session"));
        alternatives.push("X11 XKB: not an X11 session".to_owned());
        failures.push("X11 XKB is only used in an X11 session");
    }

    unavailable_detection(environment, evidence, alternatives, failures)
}

fn finish_report(
    mut report: CapabilityReport,
    evidence: Vec<CapabilityEvidence>,
    alternatives: Vec<String>,
) -> CapabilityReport {
    for item in evidence {
        report = report.with_evidence(item);
    }
    for alternative in alternatives {
        report = report.with_alternative(alternative);
    }
    report
}

fn unavailable_detection(
    environment: &DetectionEnvironment,
    mut evidence: Vec<CapabilityEvidence>,
    alternatives: Vec<String>,
    failures: Vec<&'static str>,
) -> KeyboardLayoutDetection {
    if environment.wayland {
        evidence.push(CapabilityEvidence::new("wayland_session", "present"));
    }
    let detail = if failures.is_empty() {
        "no supported source is available".to_owned()
    } else {
        failures.join("; ")
    };
    let reason = format!("No supported keyboard-layout change signal is available: {detail}.");
    let report = CapabilityReport::new(
        FEATURE_ID,
        CapabilityStatus::Unsupported {
            reason: reason.clone(),
        },
        "Keyboard layout changes are unavailable in this session.",
    )
    .with_remediation(
        "Use a Sway-compatible compositor IPC, KDE Plasma's keyboard service, or an X11 \
         session; elsewhere, watch the desktop's own layout indicator.",
    );
    KeyboardLayoutDetection {
        capability: finish_report(report, evidence, alternatives),
        endpoint: None,
    }
}

struct SwayInfo {
    keyboards: usize,
    layouts: usize,
}

fn probe_sway(path: &Path) -> Result<SwayInfo, ProbeFailure> {
    let mut stream = UnixStream::connect(path).map_err(|_| ProbeFailure {
        evidence: "unreachable",
        why: "the IPC socket could not be reached",
    })?;
    let timeout = Some(Duration::from_secs(2));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    write_ipc_message(&mut stream, SWAY_MSG_GET_INPUTS, b"").map_err(|_| ProbeFailure {
        evidence: "protocol-failed",
        why: "the IPC socket did not accept a request",
    })?;
    let (kind, payload) = read_ipc_message(&mut stream).map_err(|_| ProbeFailure {
        evidence: "protocol-failed",
        why: "the IPC socket did not answer",
    })?;
    if kind != SWAY_MSG_GET_INPUTS {
        return Err(ProbeFailure {
            evidence: "protocol-failed",
            why: "the IPC reply was not understood",
        });
    }
    let text = String::from_utf8(payload).map_err(|_| ProbeFailure {
        evidence: "protocol-failed",
        why: "the IPC reply was not understood",
    })?;
    let summary = parse_sway_inputs(&text).ok_or(ProbeFailure {
        evidence: "protocol-failed",
        why: "the IPC reply was not understood",
    })?;
    Ok(SwayInfo {
        keyboards: summary.keyboards,
        layouts: summary.layouts,
    })
}

fn write_ipc_message(stream: &mut UnixStream, kind: u32, payload: &[u8]) -> io::Result<()> {
    stream.write_all(SWAY_IPC_MAGIC)?;
    stream.write_all(&(payload.len() as u32).to_le_bytes())?;
    stream.write_all(&kind.to_le_bytes())?;
    stream.write_all(payload)?;
    stream.flush()
}

fn read_ipc_message(stream: &mut UnixStream) -> io::Result<(u32, Vec<u8>)> {
    let mut header = [0u8; 14];
    stream.read_exact(&mut header)?;
    if &header[..6] != SWAY_IPC_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not an i3-ipc message",
        ));
    }
    let length = u32::from_le_bytes(header[6..10].try_into().expect("four bytes"));
    let length = usize::try_from(length).unwrap_or(usize::MAX);
    if length > MAX_IPC_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "i3-ipc payload is too large",
        ));
    }
    let kind = u32::from_le_bytes(header[10..14].try_into().expect("four bytes"));
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload)?;
    Ok((kind, payload))
}

fn parse_sway_subscribe_reply(payload: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(payload)
        .ok()
        .and_then(|value| value.get("success").and_then(serde_json::Value::as_bool))
        == Some(true)
}

#[derive(Debug, Deserialize)]
struct SwayInput {
    #[serde(rename = "type")]
    kind: Option<String>,
    xkb_active_layout_name: Option<String>,
    xkb_active_layout_index: Option<u32>,
    xkb_layout_names: Option<Vec<Option<String>>>,
}

impl SwayInput {
    fn is_keyboard(&self) -> bool {
        self.kind.as_deref() == Some("keyboard")
    }

    fn active_layout_name(&self) -> Option<&str> {
        if let (Some(index), Some(names)) = (self.xkb_active_layout_index, &self.xkb_layout_names) {
            if let Some(name) = names
                .get(index as usize)
                .and_then(|name| name.as_deref())
                .filter(|name| !name.trim().is_empty())
            {
                return Some(name);
            }
        }
        self.xkb_active_layout_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
    }

    fn active_short_name(&self) -> Option<String> {
        self.active_layout_name().map(short_name_from_display_name)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct SwayInputs {
    keyboards: usize,
    layouts: usize,
    current: Option<String>,
}

fn parse_sway_inputs(payload: &str) -> Option<SwayInputs> {
    let inputs: Vec<SwayInput> = serde_json::from_str(payload).ok()?;
    let mut summary = SwayInputs {
        keyboards: 0,
        layouts: 0,
        current: None,
    };
    for input in inputs {
        if !input.is_keyboard() {
            continue;
        }
        summary.keyboards += 1;
        if let Some(names) = &input.xkb_layout_names {
            summary.layouts = summary.layouts.max(names.len());
        }
        if summary.current.is_none() {
            summary.current = input.active_short_name();
        }
    }
    Some(summary)
}

#[derive(Debug, Deserialize)]
struct SwayInputEvent {
    change: String,
    input: SwayInput,
}

fn parse_sway_input_event(payload: &str) -> Option<String> {
    let event: SwayInputEvent = serde_json::from_str(payload).ok()?;
    if event.change != "xkb_layout" || !event.input.is_keyboard() {
        return None;
    }
    event.input.active_short_name()
}

struct SwayKeyboardLayoutSource {
    socket: PathBuf,
    cancelled: Arc<AtomicBool>,
    cancel_stream: Arc<Mutex<Option<UnixStream>>>,
}

impl SwayKeyboardLayoutSource {
    fn new(socket: PathBuf) -> Self {
        Self {
            socket,
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_stream: Arc::new(Mutex::new(None)),
        }
    }

    fn clear_cancel_stream(&self) {
        *self
            .cancel_stream
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    fn run_connected(
        &self,
        mut stream: UnixStream,
        changed: &mut dyn FnMut(KeyboardLayoutObservation) -> bool,
    ) -> bool {
        if write_ipc_message(&mut stream, SWAY_MSG_SUBSCRIBE, br#"["input"]"#).is_err() {
            return self.cancelled.load(Ordering::Acquire);
        }
        let (kind, payload) = match read_ipc_message(&mut stream) {
            Ok(message) => message,
            Err(_) => return self.cancelled.load(Ordering::Acquire),
        };
        if kind != SWAY_MSG_SUBSCRIBE
            || !parse_sway_subscribe_reply(&String::from_utf8_lossy(&payload))
        {
            return false;
        }
        if write_ipc_message(&mut stream, SWAY_MSG_GET_INPUTS, b"").is_err() {
            return self.cancelled.load(Ordering::Acquire);
        }
        let baseline = loop {
            let (kind, payload) = match read_ipc_message(&mut stream) {
                Ok(message) => message,
                Err(_) => return self.cancelled.load(Ordering::Acquire),
            };
            if kind == SWAY_MSG_GET_INPUTS {
                break parse_sway_inputs(&String::from_utf8_lossy(&payload))
                    .and_then(|inputs| inputs.current);
            }
        };
        if let Some(short_name) = baseline {
            if !changed(KeyboardLayoutObservation {
                short_name,
                initial: true,
            }) {
                return true;
            }
        }
        loop {
            let (kind, payload) = match read_ipc_message(&mut stream) {
                Ok(message) => message,
                Err(_) => return self.cancelled.load(Ordering::Acquire),
            };
            if kind & SWAY_EVENT_BIT == 0 {
                continue;
            }
            let Ok(text) = String::from_utf8(payload) else {
                continue;
            };
            let Some(short_name) = parse_sway_input_event(&text) else {
                continue;
            };
            if !changed(KeyboardLayoutObservation {
                short_name,
                initial: false,
            }) {
                return true;
            }
        }
    }
}

impl KeyboardLayoutSource for SwayKeyboardLayoutSource {
    fn run(&mut self, changed: &mut dyn FnMut(KeyboardLayoutObservation) -> bool) -> bool {
        if self.cancelled.load(Ordering::Acquire) {
            return true;
        }
        let Ok(stream) = UnixStream::connect(&self.socket) else {
            return false;
        };
        let duplicate = stream.try_clone().ok();
        *self
            .cancel_stream
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = duplicate;
        if self.cancelled.load(Ordering::Acquire) {
            if let Some(stream) = self
                .cancel_stream
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
            {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
            self.clear_cancel_stream();
            return true;
        }
        let result = self.run_connected(stream, changed);
        self.clear_cancel_stream();
        result
    }

    fn cancel_handle(&self) -> ChangeWatchCancel {
        let cancelled = Arc::clone(&self.cancelled);
        let cancel_stream = Arc::clone(&self.cancel_stream);
        ChangeWatchCancel::new(move || {
            cancelled.store(true, Ordering::Release);
            if let Some(stream) = cancel_stream
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
            {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
        })
    }
}

fn connect_bus(address: &str) -> Result<Connection, zbus::Error> {
    BusConnectionBuilder::address(address)?.build()
}

fn fetch_kde_layouts(
    connection: &Connection,
) -> Result<Vec<(String, String, String)>, zbus::Error> {
    let proxy = Proxy::new(connection, KDE_DESTINATION, KDE_PATH, KDE_INTERFACE)?;
    proxy.call("getLayoutsList", &())
}

fn fetch_kde_layout(connection: &Connection) -> Result<u32, zbus::Error> {
    let proxy = Proxy::new(connection, KDE_DESTINATION, KDE_PATH, KDE_INTERFACE)?;
    proxy.call("getLayout", &())
}

fn kde_probe_failure(evidence: &'static str, why: &'static str) -> ProbeFailure {
    ProbeFailure { evidence, why }
}

fn probe_kde(address: &str) -> Result<usize, ProbeFailure> {
    let connection = connect_bus(address).map_err(|_| {
        kde_probe_failure("session-bus-unavailable", "the session bus is unavailable")
    })?;
    let dbus = zbus::blocking::fdo::DBusProxy::new(&connection)
        .map_err(|_| kde_probe_failure("bus-query-failed", "the session bus query failed"))?;
    let name = BusName::try_from(KDE_DESTINATION)
        .map_err(|_| kde_probe_failure("bus-query-failed", "the session bus query failed"))?;
    let owned = dbus
        .name_has_owner(name)
        .map_err(|_| kde_probe_failure("bus-query-failed", "the session bus query failed"))?;
    if !owned {
        return Err(kde_probe_failure(
            "not-running",
            "the keyboard service is not running",
        ));
    }
    let layouts = fetch_kde_layouts(&connection)
        .map_err(|_| kde_probe_failure("call-failed", "the keyboard service did not answer"))?;
    if layouts.is_empty() {
        return Err(kde_probe_failure(
            "no-layouts",
            "the keyboard service reports no layouts",
        ));
    }
    let _index = fetch_kde_layout(&connection)
        .map_err(|_| kde_probe_failure("call-failed", "the keyboard service did not answer"))?;
    Ok(layouts.len())
}

fn kde_layout_label(layouts: &[(String, String, String)], index: u32) -> Option<String> {
    let (short, display, long) = layouts.get(index as usize)?;
    let name = if !long.trim().is_empty() {
        Some(long.as_str())
    } else if !display.trim().is_empty() {
        Some(display.as_str())
    } else {
        None
    };
    let short = short.trim();
    if short.is_empty() {
        return name.map(short_name_from_display_name);
    }
    let label = layout_short_name(short, None, name);
    (!label.is_empty()).then_some(label)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KdeSignal {
    Layout(u32),
    ListChanged,
}

fn kde_signal(message: &zbus::Message) -> Option<KdeSignal> {
    let header = message.header();
    if header.interface().map(|interface| interface.as_str()) != Some(KDE_INTERFACE) {
        return None;
    }
    if header.path().map(|path| path.as_str()) != Some(KDE_PATH) {
        return None;
    }
    match header.member()?.as_str() {
        "layoutChanged" => message
            .body()
            .deserialize::<u32>()
            .ok()
            .map(KdeSignal::Layout),
        "layoutListChanged" => Some(KdeSignal::ListChanged),
        _ => None,
    }
}

fn kde_match_rule() -> Result<MatchRule<'static>, zbus::Error> {
    Ok(MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(KDE_DESTINATION)?
        .path(KDE_PATH)?
        .interface(KDE_INTERFACE)?
        .build())
}

struct KdeKeyboardLayoutSource {
    address: String,
    cancelled: Arc<AtomicBool>,
    shutdown: Arc<Mutex<Option<zbus::Connection>>>,
}

impl KdeKeyboardLayoutSource {
    fn new(address: String) -> Self {
        Self {
            address,
            cancelled: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(Mutex::new(None)),
        }
    }

    fn clear_shutdown(&self) {
        let connection = self
            .shutdown
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        drop(connection);
    }
}

impl KeyboardLayoutSource for KdeKeyboardLayoutSource {
    fn run(&mut self, changed: &mut dyn FnMut(KeyboardLayoutObservation) -> bool) -> bool {
        if self.cancelled.load(Ordering::Acquire) {
            return true;
        }
        let Ok(calls) = connect_bus(&self.address) else {
            return false;
        };
        let Ok(watch) = connect_bus(&self.address) else {
            return false;
        };
        *self
            .shutdown
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(watch.inner().clone());
        if self.cancelled.load(Ordering::Acquire) {
            self.clear_shutdown();
            return true;
        }
        let Ok(rule) = kde_match_rule() else {
            self.clear_shutdown();
            return false;
        };
        let Ok(messages) = MessageIterator::for_match_rule(rule, &watch, Some(16)) else {
            self.clear_shutdown();
            return false;
        };
        let Ok(mut layouts) = fetch_kde_layouts(&calls) else {
            self.clear_shutdown();
            return false;
        };
        if layouts.is_empty() {
            self.clear_shutdown();
            return false;
        }
        let mut current: Option<String> = None;
        let mut emit = |name: Option<String>, initial: bool| -> bool {
            let Some(name) = name else {
                return true;
            };
            if !initial && current.as_deref() == Some(name.as_str()) {
                return true;
            }
            current = Some(name.clone());
            changed(KeyboardLayoutObservation {
                short_name: name,
                initial,
            })
        };
        let current_layout = fetch_kde_layout(&calls).ok();
        if let Some(index) = current_layout {
            let label = kde_layout_label(&layouts, index);
            if !emit(label, true) {
                self.clear_shutdown();
                return true;
            }
        }
        for message in messages {
            let Ok(message) = message else {
                let cancelled = self.cancelled.load(Ordering::Acquire);
                self.clear_shutdown();
                return cancelled;
            };
            let Some(signal) = kde_signal(&message) else {
                continue;
            };
            let label = match signal {
                KdeSignal::Layout(index) => {
                    let mut label = kde_layout_label(&layouts, index);
                    if label.is_none() {
                        if let Ok(updated) = fetch_kde_layouts(&calls) {
                            layouts = updated;
                            label = kde_layout_label(&layouts, index);
                        }
                    }
                    label
                }
                KdeSignal::ListChanged => {
                    if let Ok(updated) = fetch_kde_layouts(&calls) {
                        layouts = updated;
                    }
                    fetch_kde_layout(&calls)
                        .ok()
                        .and_then(|index| kde_layout_label(&layouts, index))
                }
            };
            if !emit(label, false) {
                self.clear_shutdown();
                return true;
            }
        }
        self.clear_shutdown();
        false
    }

    fn cancel_handle(&self) -> ChangeWatchCancel {
        let cancelled = Arc::clone(&self.cancelled);
        let shutdown = Arc::clone(&self.shutdown);
        ChangeWatchCancel::new(move || {
            cancelled.store(true, Ordering::Release);
            let connection = shutdown
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            if let Some(connection) = connection {
                let _ = async_io::block_on(connection.close());
            }
        })
    }
}

fn read_rules_names(
    connection: &RustConnection,
    root: x11rb::protocol::xproto::Window,
) -> Result<Option<XkbRulesNames>, ()> {
    let atom = connection
        .intern_atom(false, XKB_RULES_NAMES_ATOM)
        .map_err(|_| ())?
        .reply()
        .map_err(|_| ())?
        .atom;
    let reply = connection
        .get_property(false, root, atom, AtomEnum::ANY, 0, XKB_PROPERTY_WORDS)
        .map_err(|_| ())?
        .reply()
        .map_err(|_| ())?;
    if reply.format != 8 {
        return Ok(None);
    }
    Ok(parse_rules_names(&reply.value))
}

fn duplicate_fd(raw: std::os::fd::RawFd) -> Option<OwnedFd> {
    // SAFETY: `dup` returns a new descriptor owned by this process, or -1.
    let duplicate = unsafe { libc::dup(raw) };
    if duplicate < 0 {
        return None;
    }
    // SAFETY: the descriptor was just returned by `dup` and is uniquely owned.
    Some(unsafe { OwnedFd::from_raw_fd(duplicate) })
}

fn shutdown_fd_slot(slot: &Arc<Mutex<Option<OwnedFd>>>) {
    if let Some(fd) = slot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
    {
        // SAFETY: the fd is a live duplicate owned by the slot.
        unsafe {
            libc::shutdown(fd.as_raw_fd(), libc::SHUT_RDWR);
        }
    }
}

fn probe_x11(display: &str) -> Result<usize, ProbeFailure> {
    let (connection, screen_number) =
        RustConnection::connect(Some(display)).map_err(|_| ProbeFailure {
            evidence: "connection-failed",
            why: "the X11 display could not be reached",
        })?;
    let extension = connection
        .extension_information(xkb::X11_EXTENSION_NAME)
        .map_err(|_| ProbeFailure {
            evidence: "connection-failed",
            why: "the X11 display could not be reached",
        })?;
    if extension.is_none() {
        return Err(ProbeFailure {
            evidence: "extension-missing",
            why: "XKB is not available on the X server",
        });
    }
    let cookie = xkb::use_extension(&connection, 1, 0).map_err(|_| ProbeFailure {
        evidence: "extension-missing",
        why: "XKB is not available on the X server",
    })?;
    let version = cookie.reply().map_err(|_| ProbeFailure {
        evidence: "extension-missing",
        why: "XKB is not available on the X server",
    })?;
    if !version.supported || version.server_major < 1 {
        return Err(ProbeFailure {
            evidence: "extension-missing",
            why: "XKB is not available on the X server",
        });
    }
    let root = connection
        .setup()
        .roots
        .get(screen_number)
        .map(|screen| screen.root)
        .ok_or(ProbeFailure {
            evidence: "connection-failed",
            why: "the X11 display reported no screen",
        })?;
    let rules = read_rules_names(&connection, root)
        .map_err(|_| ProbeFailure {
            evidence: "rules-missing",
            why: "the X server properties could not be read",
        })?
        .ok_or(ProbeFailure {
            evidence: "rules-missing",
            why: "the X server reports no keyboard layouts",
        })?;
    let cookie = connection
        .xkb_get_state(xkb::ID::USE_CORE_KBD.into())
        .map_err(|_| ProbeFailure {
            evidence: "state-unavailable",
            why: "the X server did not report keyboard state",
        })?;
    let state = cookie.reply().map_err(|_| ProbeFailure {
        evidence: "state-unavailable",
        why: "the X server did not report keyboard state",
    })?;
    let group = u8::from(state.group);
    if rules.label_for_group(group).is_none() {
        return Err(ProbeFailure {
            evidence: "rules-missing",
            why: "the X server reports no keyboard layouts",
        });
    }
    Ok(rules.layouts.len())
}

struct X11KeyboardLayoutSource {
    display: String,
    cancelled: Arc<AtomicBool>,
    cancel_fd: Arc<Mutex<Option<OwnedFd>>>,
}

impl X11KeyboardLayoutSource {
    fn new(display: String) -> Self {
        Self {
            display,
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_fd: Arc::new(Mutex::new(None)),
        }
    }

    fn clear_cancel_fd(&self) {
        *self
            .cancel_fd
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    fn run_connected(
        &self,
        connection: &RustConnection,
        root: x11rb::protocol::xproto::Window,
        changed: &mut dyn FnMut(KeyboardLayoutObservation) -> bool,
    ) -> bool {
        if connection
            .extension_information(xkb::X11_EXTENSION_NAME)
            .ok()
            .flatten()
            .is_none()
        {
            return false;
        }
        let Ok(cookie) = xkb::use_extension(connection, 1, 0) else {
            return false;
        };
        if cookie.reply().is_err() {
            return false;
        }
        let Ok(Some(mut rules)) = read_rules_names(connection, root) else {
            return false;
        };
        let selection = xkb::SelectEventsAux::new();
        let Ok(cookie) = connection.xkb_select_events(
            xkb::ID::USE_CORE_KBD.into(),
            xkb::EventType::default(),
            xkb::EventType::STATE_NOTIFY,
            xkb::MapPart::default(),
            xkb::MapPart::default(),
            &selection,
        ) else {
            return false;
        };
        if cookie.check().is_err() || connection.flush().is_err() {
            return false;
        }
        let Ok(cookie) = connection.xkb_get_state(xkb::ID::USE_CORE_KBD.into()) else {
            return false;
        };
        let Ok(state) = cookie.reply() else {
            return self.cancelled.load(Ordering::Acquire);
        };
        let mut last_group = u8::from(state.group);
        if let Some(short_name) = rules.label_for_group(last_group) {
            if !changed(KeyboardLayoutObservation {
                short_name,
                initial: true,
            }) {
                return true;
            }
        }
        loop {
            match connection.wait_for_event() {
                Ok(Event::XkbStateNotify(event)) => {
                    let group = u8::from(event.group);
                    if group == last_group {
                        continue;
                    }
                    last_group = group;
                    if let Ok(Some(updated)) = read_rules_names(connection, root) {
                        rules = updated;
                    }
                    if let Some(short_name) = rules.label_for_group(group) {
                        if !changed(KeyboardLayoutObservation {
                            short_name,
                            initial: false,
                        }) {
                            return true;
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => return self.cancelled.load(Ordering::Acquire),
            }
        }
    }
}

impl KeyboardLayoutSource for X11KeyboardLayoutSource {
    fn run(&mut self, changed: &mut dyn FnMut(KeyboardLayoutObservation) -> bool) -> bool {
        if self.cancelled.load(Ordering::Acquire) {
            return true;
        }
        let Ok((connection, screen_number)) = RustConnection::connect(Some(&self.display)) else {
            return false;
        };
        let Some(root) = connection
            .setup()
            .roots
            .get(screen_number)
            .map(|screen| screen.root)
        else {
            return false;
        };
        let Some(duplicate) = duplicate_fd(connection.stream().as_raw_fd()) else {
            return false;
        };
        *self
            .cancel_fd
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(duplicate);
        if self.cancelled.load(Ordering::Acquire) {
            shutdown_fd_slot(&self.cancel_fd);
            self.clear_cancel_fd();
            return true;
        }
        let result = self.run_connected(&connection, root, changed);
        self.clear_cancel_fd();
        result
    }

    fn cancel_handle(&self) -> ChangeWatchCancel {
        let cancelled = Arc::clone(&self.cancelled);
        let cancel_fd = Arc::clone(&self.cancel_fd);
        ChangeWatchCancel::new(move || {
            cancelled.store(true, Ordering::Release);
            shutdown_fd_slot(&cancel_fd);
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct XkbRulesNames {
    layouts: Vec<String>,
    variants: Vec<String>,
}

impl XkbRulesNames {
    fn label_for_group(&self, group: u8) -> Option<String> {
        if self.layouts.is_empty() {
            return None;
        }
        let index = usize::from(group) % self.layouts.len();
        let code = self.layouts.get(index)?;
        let variant = self
            .variants
            .get(index)
            .map(String::as_str)
            .filter(|variant| !variant.trim().is_empty());
        let label = layout_short_name(code, variant, None);
        (!label.is_empty()).then_some(label)
    }
}

fn parse_rules_names(value: &[u8]) -> Option<XkbRulesNames> {
    let mut fields = value.split(|byte| *byte == 0);
    let _rules = fields.next()?;
    let _model = fields.next()?;
    let layout_field = fields.next()?;
    let variant_field = fields.next()?;
    let layout_text = std::str::from_utf8(layout_field).ok()?;
    let layouts: Vec<String> = layout_text
        .split(',')
        .map(str::trim)
        .filter(|layout| !layout.is_empty())
        .map(str::to_owned)
        .collect();
    if layouts.is_empty() {
        return None;
    }
    let variant_text = std::str::from_utf8(variant_field).ok()?;
    let variants: Vec<String> = variant_text
        .split(',')
        .map(str::trim)
        .map(str::to_owned)
        .collect();
    Some(XkbRulesNames { layouts, variants })
}

fn split_parenthetical(value: &str) -> (&str, Option<&str>) {
    let value = value.trim();
    if let Some(open) = value.find('(') {
        if let Some(close_offset) = value[open + 1..].find(')') {
            let close = open + 1 + close_offset;
            let base = value[..open].trim();
            let inner = value[open + 1..close].trim();
            if !base.is_empty() {
                return (base, (!inner.is_empty()).then_some(inner));
            }
        }
    }
    (value, None)
}

fn clean_variant(value: &str) -> String {
    let trimmed = value.trim().trim_end_matches(['.', ',']);
    let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    let uppercase = collapsed.to_uppercase();
    let limited: String = uppercase.chars().take(MAX_VARIANT_CHARS).collect();
    limited.trim_end().to_owned()
}

fn variant_from_parenthetical(code: Option<&str>, parenthetical: &str) -> Option<String> {
    let inner = parenthetical.trim();
    if inner.is_empty() {
        return None;
    }
    let mut segments = inner
        .split(',')
        .map(str::trim)
        .filter(|segment| !segment.is_empty());
    let first = segments.next()?;
    if let Some(code) = code {
        if first.eq_ignore_ascii_case(code) {
            let next = segments.next()?;
            let cleaned = clean_variant(next);
            return (!cleaned.is_empty()).then_some(cleaned);
        }
    }
    let cleaned = clean_variant(first);
    (!cleaned.is_empty()).then_some(cleaned)
}

fn compose_short_name(code: &str, variant: Option<String>) -> String {
    let code = code.trim();
    match variant.filter(|variant| !variant.is_empty()) {
        Some(variant) => format!("{code} ({variant})"),
        None => code.to_owned(),
    }
}

fn compact_label(value: &str) -> String {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.to_uppercase()
}

fn language_code(lowercase: &str) -> Option<&'static str> {
    Some(match lowercase {
        "albanian" => "AL",
        "arabic" => "AR",
        "armenian" => "AM",
        "basque" => "ES",
        "belarusian" => "BY",
        "bengali" => "BD",
        "bosnian" => "BA",
        "breton" => "FR",
        "bulgarian" => "BG",
        "catalan" => "CAT",
        "chinese" => "CN",
        "croatian" => "HR",
        "czech" => "CZ",
        "danish" => "DK",
        "dutch" => "NL",
        "english" => "US",
        "estonian" => "EE",
        "finnish" => "FI",
        "french" => "FR",
        "galician" => "ES",
        "georgian" => "GE",
        "german" => "DE",
        "greek" => "GR",
        "hebrew" => "IL",
        "hindi" => "IN",
        "hungarian" => "HU",
        "icelandic" => "IS",
        "indonesian" => "ID",
        "irish" => "IE",
        "italian" => "IT",
        "japanese" => "JP",
        "korean" => "KR",
        "latvian" => "LV",
        "lithuanian" => "LT",
        "malay" => "MY",
        "norwegian" => "NO",
        "occitan" => "FR",
        "persian" => "IR",
        "polish" => "PL",
        "portuguese" => "PT",
        "romanian" => "RO",
        "russian" => "RU",
        "serbian" => "RS",
        "slovak" => "SK",
        "slovenian" => "SI",
        "spanish" => "ES",
        "swedish" => "SE",
        "thai" => "TH",
        "turkish" => "TR",
        "ukrainian" => "UA",
        "vietnamese" => "VN",
        "welsh" => "GB",
        _ => return None,
    })
}

/// A compact label for one layout: its code uppercased, with a variant in
/// parentheses only when it distinguishes layouts.
pub fn layout_short_name(code: &str, variant: Option<&str>, display_name: Option<&str>) -> String {
    let code = code.trim();
    let (base, inline_parenthetical) = split_parenthetical(code);
    if base.is_empty() {
        return display_name
            .map(short_name_from_display_name)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "?".to_owned());
    }
    let code = base.to_uppercase();
    let explicit_variant = variant
        .map(str::trim)
        .filter(|variant| !variant.is_empty())
        .map(clean_variant)
        .filter(|variant| !variant.is_empty());
    let variant = explicit_variant
        .or_else(|| {
            inline_parenthetical
                .map(clean_variant)
                .filter(|variant| !variant.is_empty())
        })
        .or_else(|| {
            display_name.and_then(|display_name| {
                let (_, parenthetical) = split_parenthetical(display_name);
                parenthetical.and_then(|parenthetical| {
                    variant_from_parenthetical(Some(&code), parenthetical)
                })
            })
        });
    compose_short_name(&code, variant)
}

/// A compact label derived from a keyboard layout's display name, such as
/// "English (US)" to "US" or "French (AZERTY)" to "FR (AZERTY)".
pub fn short_name_from_display_name(name: &str) -> String {
    let name = name.trim();
    let (base, parenthetical) = split_parenthetical(name);
    if base.is_empty() {
        return "?".to_owned();
    }
    let lowercase = base.to_lowercase();
    if lowercase == "english" {
        let code = match parenthetical.map(str::trim) {
            Some(parenthetical)
                if parenthetical.eq_ignore_ascii_case("uk")
                    || parenthetical.eq_ignore_ascii_case("gb") =>
            {
                "GB"
            }
            _ => "US",
        };
        let variant = parenthetical.and_then(|parenthetical| {
            if parenthetical.eq_ignore_ascii_case("uk") || parenthetical.eq_ignore_ascii_case("gb")
            {
                None
            } else {
                variant_from_parenthetical(Some(code), parenthetical)
            }
        });
        return compose_short_name(code, variant);
    }
    let code = language_code(&lowercase)
        .map(str::to_owned)
        .unwrap_or_else(|| compact_label(base));
    let variant = parenthetical
        .and_then(|parenthetical| variant_from_parenthetical(Some(&code), parenthetical));
    compose_short_name(&code, variant)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Child;

    #[test]
    fn short_names_use_the_layout_code_and_only_distinguishing_variants() {
        for (code, variant, display, expected) in [
            ("us", None, None, "US"),
            ("de", None, Some("German"), "DE"),
            (
                "us",
                Some("dvorak"),
                Some("English (Dvorak)"),
                "US (DVORAK)",
            ),
            (
                "us",
                None,
                Some("English (US, intl., with dead keys)"),
                "US (INTL)",
            ),
            ("us", None, Some("English (US)"), "US"),
            ("fr", None, Some("French (AZERTY)"), "FR (AZERTY)"),
            ("fr", Some("azerty"), None, "FR (AZERTY)"),
            ("us", Some("intl"), None, "US (INTL)"),
            ("", None, Some("French (AZERTY)"), "FR (AZERTY)"),
            ("us", Some(""), Some("English (US)"), "US"),
            ("ru", None, Some("Russian (phonetic)"), "RU (PHONETIC)"),
        ] {
            assert_eq!(
                layout_short_name(code, variant, display),
                expected,
                "{code:?} {variant:?} {display:?}"
            );
        }
    }

    #[test]
    fn display_names_map_to_compact_labels() {
        for (name, expected) in [
            ("English (US)", "US"),
            ("English (UK)", "GB"),
            ("English (Dvorak)", "US (DVORAK)"),
            ("German", "DE"),
            ("French (AZERTY)", "FR (AZERTY)"),
            ("Russian (phonetic)", "RU (PHONETIC)"),
            ("Spanish (Latin American)", "ES (LATIN AMERIC)"),
            ("Klingon (KL)", "KLINGON (KL)"),
        ] {
            assert_eq!(short_name_from_display_name(name), expected, "{name}");
        }
    }

    #[test]
    fn sway_events_parse_layout_changes_and_ignore_other_input_updates() {
        let event = r#"{
            "change": "xkb_layout",
            "input": {
                "identifier": "1:1:keyboard",
                "name": "Keyboard",
                "vendor": 1,
                "product": 1,
                "type": "keyboard",
                "xkb_layout_names": ["English (US)", "German"],
                "xkb_active_layout_index": 1,
                "xkb_active_layout_name": "German"
            }
        }"#;
        assert_eq!(parse_sway_input_event(event).as_deref(), Some("DE"));

        let by_name = r#"{
            "change": "xkb_layout",
            "input": {
                "type": "keyboard",
                "xkb_active_layout_name": "French (AZERTY)"
            }
        }"#;
        assert_eq!(
            parse_sway_input_event(by_name).as_deref(),
            Some("FR (AZERTY)")
        );

        for ignored in [
            r#"{"change":"xkb_keymap","input":{"type":"keyboard","xkb_active_layout_name":"German"}}"#,
            r#"{"change":"xkb_layout","input":{"type":"pointer","xkb_active_layout_name":"German"}}"#,
            r#"{"change":"xkb_layout","input":{"type":"keyboard","xkb_layout_names":[null],"xkb_active_layout_index":0,"xkb_active_layout_name":null}}"#,
            "not json",
        ] {
            assert_eq!(parse_sway_input_event(ignored), None, "{ignored}");
        }
    }

    #[test]
    fn sway_inputs_provide_a_baseline_without_device_names() {
        let inputs = r#"[
            {"type":"pointer","name":"Mouse"},
            {"type":"keyboard","name":"Keyboard","xkb_layout_names":[null],"xkb_active_layout_index":0,"xkb_active_layout_name":null},
            {"type":"keyboard","name":"Other","xkb_layout_names":["English (US)","German"],"xkb_active_layout_index":0,"xkb_active_layout_name":"English (US)"}
        ]"#;
        let summary = parse_sway_inputs(inputs).expect("valid inputs");
        assert_eq!(summary.keyboards, 2);
        assert_eq!(summary.layouts, 2);
        assert_eq!(summary.current.as_deref(), Some("US"));
        assert!(parse_sway_inputs("{}").is_none());
    }

    #[test]
    fn rules_names_resolve_each_group_and_its_variant() {
        let rules = parse_rules_names(b"evdev\0pc105\0us,de,fr\0,,azerty\0grp:alt_shift_toggle\0")
            .expect("rules names");
        assert_eq!(rules.layouts, ["us", "de", "fr"]);
        assert_eq!(rules.label_for_group(0).as_deref(), Some("US"));
        assert_eq!(rules.label_for_group(1).as_deref(), Some("DE"));
        assert_eq!(rules.label_for_group(2).as_deref(), Some("FR (AZERTY)"));
        assert_eq!(rules.label_for_group(3).as_deref(), Some("US"));
        assert_eq!(parse_rules_names(b"evdev\0pc105\0\0\0"), None);
        assert_eq!(parse_rules_names(b"evdev\0pc105\0us"), None);
    }

    #[test]
    fn sway_ipc_source_subscribes_reads_a_baseline_and_reports_layout_changes() {
        use std::{os::unix::net::UnixListener, sync::mpsc, thread, time::Duration};

        let directory = tempfile::tempdir().expect("temporary directory");
        let socket_path = directory.path().join("sway.sock");
        let listener = UnixListener::bind(&socket_path).expect("fake Sway socket");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("client connects");
            let (kind, payload) = read_ipc_message(&mut stream).expect("subscribe request");
            assert_eq!(kind, SWAY_MSG_SUBSCRIBE);
            assert_eq!(std::str::from_utf8(&payload).expect("utf8"), r#"["input"]"#);
            write_ipc_message(&mut stream, SWAY_MSG_SUBSCRIBE, br#"{"success":true}"#)
                .expect("subscribe reply");
            let (kind, payload) = read_ipc_message(&mut stream).expect("inputs request");
            assert_eq!(kind, SWAY_MSG_GET_INPUTS);
            assert!(payload.is_empty());
            let inputs = br#"[{"type":"keyboard","name":"Keyboard","xkb_layout_names":["English (US)","German"],"xkb_active_layout_index":0,"xkb_active_layout_name":"English (US)"}]"#;
            write_ipc_message(&mut stream, SWAY_MSG_GET_INPUTS, inputs).expect("inputs reply");
            let event = br#"{"change":"xkb_layout","input":{"type":"keyboard","name":"Keyboard","xkb_layout_names":["English (US)","German"],"xkb_active_layout_index":1,"xkb_active_layout_name":"German"}}"#;
            write_ipc_message(&mut stream, SWAY_EVENT_BIT | 21, event).expect("layout event");
            // Stay connected until the client cancels and shuts the socket down.
            let mut byte = [0u8; 1];
            let _ = stream.read(&mut byte);
        });

        let mut source = SwayKeyboardLayoutSource::new(socket_path);
        let cancel = source.cancel_handle();
        let (sender, receiver) = mpsc::channel();
        let worker = thread::spawn(move || {
            source.run(&mut |observation| {
                let _ = sender.send(observation);
                true
            })
        });

        let first = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("baseline observation");
        assert_eq!(
            first,
            KeyboardLayoutObservation {
                short_name: "US".to_owned(),
                initial: true,
            }
        );
        let next = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("change observation");
        assert_eq!(
            next,
            KeyboardLayoutObservation {
                short_name: "DE".to_owned(),
                initial: false,
            }
        );

        cancel.cancel();
        assert!(worker.join().expect("source thread exits"));
        server.join().expect("fake server exits");
    }

    struct FakeKdeKeyboard {
        current: Arc<Mutex<u32>>,
    }

    #[zbus::interface(name = "org.kde.KeyboardLayouts")]
    impl FakeKdeKeyboard {
        #[zbus(name = "getLayoutsList")]
        fn get_layouts_list(&self) -> Vec<(String, String, String)> {
            vec![
                ("us".to_owned(), String::new(), "English (US)".to_owned()),
                ("fr".to_owned(), String::new(), "French (AZERTY)".to_owned()),
            ]
        }

        #[zbus(name = "getLayout")]
        fn get_layout(&self) -> u32 {
            *self.current.lock().expect("layout index")
        }

        #[zbus(name = "emitLayoutChanged")]
        async fn emit_layout_changed(
            &self,
            index: u32,
            #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        ) -> zbus::fdo::Result<()> {
            *self.current.lock().expect("layout index") = index;
            Self::layout_changed(&emitter, index)
                .await
                .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))
        }

        #[zbus(signal)]
        #[zbus(name = "layoutChanged")]
        async fn layout_changed(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            index: u32,
        ) -> zbus::Result<()>;
    }

    #[test]
    fn kde_source_reads_the_list_and_follows_layout_changed_signals() {
        use std::{sync::mpsc, thread, time::Duration};

        let Some(bus) = crate::test_bus::PrivateBus::start(KDE_DESTINATION, |builder| {
            builder.serve_at(
                KDE_PATH,
                FakeKdeKeyboard {
                    current: Arc::new(Mutex::new(0)),
                },
            )
        }) else {
            return;
        };
        let layout_count = probe_kde(&bus.address).expect("fake KDE service probes");
        assert_eq!(layout_count, 2);

        let mut source = KdeKeyboardLayoutSource::new(bus.address.clone());
        let cancel = source.cancel_handle();
        let (sender, receiver) = mpsc::channel();
        let worker = thread::spawn(move || {
            source.run(&mut |observation| {
                let _ = sender.send(observation);
                true
            })
        });
        let first = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("baseline observation");
        assert_eq!(
            first,
            KeyboardLayoutObservation {
                short_name: "US".to_owned(),
                initial: true,
            }
        );

        let calls = connect_bus(&bus.address).expect("connect to the private bus");
        let proxy =
            Proxy::new(&calls, KDE_DESTINATION, KDE_PATH, KDE_INTERFACE).expect("keyboard proxy");
        let result: zbus::Result<()> = proxy.call("emitLayoutChanged", &(1u32,));
        result.expect("emit layoutChanged");
        let next = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("change observation");
        assert_eq!(
            next,
            KeyboardLayoutObservation {
                short_name: "FR (AZERTY)".to_owned(),
                initial: false,
            }
        );

        cancel.cancel();
        worker.join().expect("KDE source thread exits");
    }

    struct TestServer(Child);

    impl Drop for TestServer {
        fn drop(&mut self) {
            // SIGTERM lets Xvfb remove its socket and lock file.
            if let Ok(pid) = libc::pid_t::try_from(self.0.id()) {
                // SAFETY: signals only the child this guard spawned.
                unsafe { libc::kill(pid, libc::SIGTERM) };
            }
            let _ = self.0.wait();
        }
    }

    fn start_private_xvfb() -> Option<(TestServer, String)> {
        use std::{
            fs,
            process::{Command, Stdio},
            thread,
            time::{Duration, Instant},
        };

        Command::new("Xvfb").arg("-help").output().ok()?;
        for number in 300..400 {
            let socket = format!("/tmp/.X11-unix/X{number}");
            if fs::metadata(&socket).is_ok()
                || fs::metadata(format!("/tmp/.X{number}-lock")).is_ok()
            {
                continue;
            }
            let display = format!(":{number}");
            let Ok(mut child) = Command::new("Xvfb")
                .arg(&display)
                .args(["-nolisten", "tcp", "-noreset", "-screen", "0", "320x240x24"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            else {
                continue;
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
                let ours = fs::metadata(&socket).is_ok()
                    && RustConnection::connect(Some(&display)).is_ok_and(|(connection, screen)| {
                        connection.setup().roots.get(screen).is_some_and(|root| {
                            (root.width_in_pixels, root.height_in_pixels) == (320, 240)
                        })
                    });
                if ours && matches!(child.try_wait(), Ok(None)) {
                    return Some((TestServer(child), display));
                }
                thread::sleep(Duration::from_millis(10));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        None
    }

    #[test]
    fn x11_probe_and_source_report_the_current_layout() {
        use std::{sync::mpsc, thread, time::Duration};

        let Some((_server, display)) = start_private_xvfb() else {
            crate::test_support::skip("Xvfb is not available");
            return;
        };
        let layouts = probe_x11(&display).expect("Xvfb exposes XKB rules names");
        assert!(layouts >= 1);

        let mut source = X11KeyboardLayoutSource::new(display.clone());
        let cancel = source.cancel_handle();
        let (sender, receiver) = mpsc::channel();
        let worker = thread::spawn(move || {
            source.run(&mut |observation| {
                let _ = sender.send(observation);
                true
            })
        });
        let first = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("baseline observation");
        assert!(first.initial);
        assert!(!first.short_name.is_empty());
        cancel.cancel();
        worker.join().expect("X11 source thread exits");
    }

    #[test]
    fn sway_detection_selects_an_answering_ipc_socket() {
        use std::{os::unix::net::UnixListener, thread};

        let directory = tempfile::tempdir().expect("temporary directory");
        let socket = directory.path().join("sway.sock");
        let listener = UnixListener::bind(&socket).expect("fake Sway socket");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("probe connects");
            let (kind, _) = read_ipc_message(&mut stream).expect("inputs request");
            assert_eq!(kind, SWAY_MSG_GET_INPUTS);
            let inputs = br#"[{"type":"keyboard","xkb_layout_names":["English (US)","German"],"xkb_active_layout_index":0,"xkb_active_layout_name":"English (US)"}]"#;
            write_ipc_message(&mut stream, SWAY_MSG_GET_INPUTS, inputs).expect("inputs reply");
        });
        let detection = detect_with(&DetectionEnvironment {
            sway_socket: Some(socket),
            session_bus_address: None,
            x11_display: None,
            x11_session: false,
            wayland: false,
        });
        server.join().expect("fake server exits");
        let report = detection.capability();
        assert!(matches!(report.status, CapabilityStatus::Supported));
        assert_eq!(report.selected_backend.as_deref(), Some("Sway IPC"));
        assert!(
            report
                .evidence
                .iter()
                .any(|item| item.key == "keyboard_devices" && item.value == "1")
        );
        assert!(
            report
                .evidence
                .iter()
                .any(|item| item.key == "layouts" && item.value == "2")
        );
        assert!(detection.into_source().is_some());
    }

    #[test]
    fn unavailable_detection_reports_evidence_and_remediation() {
        let detection = detect_with(&DetectionEnvironment {
            sway_socket: None,
            session_bus_address: None,
            x11_display: None,
            x11_session: false,
            wayland: true,
        });
        let report = detection.capability();
        assert!(matches!(
            report.status,
            CapabilityStatus::Unsupported { .. }
        ));
        assert!(report.remediation.is_some());
        assert!(
            report
                .evidence
                .iter()
                .any(|item| item.key == "wayland_session" && item.value == "present")
        );
        assert!(report.evidence.iter().any(|item| item.key == "sway_ipc"));
        assert!(report.evidence.iter().any(|item| item.key == "x11_xkb"));
        assert!(detection.into_source().is_none());
    }
}
