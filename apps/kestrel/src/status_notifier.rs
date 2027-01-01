use crate::{
    ApplicationCommand, ApplicationViewModel, FocusTarget, KeepAwakeCommand, KeepAwakeStamp,
    QuickToggleId, QuickToggleViewModel, RecordingCommand, RecordingRequest, RecordingViewModel,
    ShelfCommand,
    tray_icon::{application_icons as application_icon_pixmaps, readout_icon},
};
use async_channel::Sender;
use kestrel_core::{CapabilityReport, CapabilityStatus, KEEP_AWAKE_PRESETS};
use ksni::{
    Category, Icon, MenuItem, Status, ToolTip, Tray,
    blocking::{Handle, TrayMethods},
    menu::{StandardItem, Submenu},
};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    path::Path,
    sync::{Arc, Mutex},
};

pub const FEATURE_ID: &str = "app.status-notifier";
const APPLICATION_ICON: &str = "io.github.kamleshkc2002.Kestrel";

pub struct StatusNotifierIntegration {
    handle: Option<Handle<KestrelTray>>,
    sender: Sender<ApplicationCommand>,
    capability: CapabilityReport,
}

impl StatusNotifierIntegration {
    pub fn start(sender: Sender<ApplicationCommand>) -> Self {
        let tray = KestrelTray {
            sender: sender.clone(),
            keep_awake: TrayKeepAwake::default(),
            update: TrayUpdate::default(),
            shelf: TrayShelf::default(),
            switcher: TraySwitcher::default(),
            recording: TrayRecording::default(),
            icons: application_icon_pixmaps()
                .into_iter()
                .map(|pixels| Icon {
                    width: pixels.width,
                    height: pixels.height,
                    data: pixels.argb,
                })
                .collect(),
            icon_theme_path: application_icon_theme_path(std::env::var_os("APPDIR").as_deref()),
        };
        // A sandbox cannot own the item's well-known name, so it registers the
        // connection's unique name, which watchers accept the same way.
        let sandboxed = kestrel_platform::sandbox::flatpak();
        let spawned = if sandboxed {
            tray.disable_dbus_name(true).spawn()
        } else {
            tray.spawn()
        };
        match spawned {
            Ok(handle) => Self {
                handle: Some(handle),
                sender,
                capability: CapabilityReport::new(
                    FEATURE_ID,
                    CapabilityStatus::Supported,
                    "The desktop tray host accepted the optional StatusNotifierItem.",
                )
                .with_selected_backend("StatusNotifierItem over the user session D-Bus"),
            },
            Err(error) if sandboxed => Self {
                handle: None,
                sender,
                capability: kestrel_platform::sandbox::unsupported(
                    FEATURE_ID,
                    "The tray cannot register inside the sandbox.",
                    kestrel_platform::sandbox::SandboxReason::TrayName,
                )
                .with_evidence(kestrel_core::CapabilityEvidence::new(
                    "registration_error",
                    error.to_string(),
                )),
            },
            Err(error) => Self {
                handle: None,
                sender,
                capability: unavailable_capability(format!(
                    "StatusNotifierItem registration failed: {error}"
                )),
            },
        }
    }

    pub fn capability(&self) -> CapabilityReport {
        self.capability.clone()
    }

    /// The capability while the tray is off: whether a tray host is running,
    /// found without registering an item.
    pub fn probe() -> CapabilityReport {
        match kestrel_platform::tray_host::tray_host_present() {
            Ok(true) => CapabilityReport::new(
                FEATURE_ID,
                CapabilityStatus::Supported,
                "A desktop tray host can show the optional tray entry.",
            )
            .with_selected_backend("StatusNotifierItem over the user session D-Bus"),
            Ok(false) => unavailable_capability("no StatusNotifierItem tray host is running"),
            Err(reason) => unavailable_capability(reason),
        }
    }

    /// Publishes monitor readouts as tray items; `None` without a tray host.
    pub fn readout_sink(&self) -> Option<TrayReadoutSink> {
        self.handle.as_ref().map(|_| TrayReadoutSink {
            sender: self.sender.clone(),
            items: Arc::default(),
        })
    }

    /// Publishes the keep-awake menu state; `None` without a tray host.
    pub fn keep_awake_sink(&self) -> Option<TrayKeepAwakeSink> {
        self.handle.as_ref().map(|handle| TrayKeepAwakeSink {
            handle: handle.clone(),
            published: Arc::default(),
        })
    }

    /// Publishes the update item; `None` without a tray host.
    pub fn update_sink(&self) -> Option<TrayUpdateSink> {
        self.handle.as_ref().map(|handle| TrayUpdateSink {
            handle: handle.clone(),
            published: Arc::default(),
        })
    }

    /// Publishes whether the Shelf item shows; `None` without a tray host.
    pub fn shelf_sink(&self) -> Option<TrayShelfSink> {
        self.handle.as_ref().map(|handle| TrayShelfSink {
            handle: handle.clone(),
            published: Arc::default(),
        })
    }

    /// Publishes whether the Window switcher items show; `None` without a tray host.
    pub fn switcher_sink(&self) -> Option<TraySwitcherSink> {
        self.handle.as_ref().map(|handle| TraySwitcherSink {
            handle: handle.clone(),
            published: Arc::default(),
        })
    }

    /// Publishes the recording tooltip and stop item; `None` without a tray host.
    pub fn recording_sink(&self) -> Option<TrayRecordingSink> {
        self.handle.as_ref().map(|handle| TrayRecordingSink {
            handle: handle.clone(),
            published: Arc::default(),
        })
    }
}

impl Drop for StatusNotifierIntegration {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.shutdown().wait();
        }
    }
}

/// One monitor readout shown as its own tray item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayReadout {
    /// Stable per readout; it names the item for hosts that remember placement.
    pub key: String,
    pub label: &'static str,
    /// Few letters for the icon, such as "MEM".
    pub icon_label: &'static str,
    /// Full reading for the title, tooltip, and menu, such as "1.6 Mbit/s".
    pub value: String,
    /// Icon text short enough for a square panel icon, such as "1.6Mb".
    pub compact: String,
    pub detail: String,
}

/// Keeps one tray item per configured readout: adds, updates, and removes
/// items as the configuration and readings change.
#[derive(Clone)]
pub struct TrayReadoutSink {
    sender: Sender<ApplicationCommand>,
    items: Arc<Mutex<ReadoutItems>>,
}

struct ReadoutItem {
    handle: Handle<ReadoutTray>,
    readout: TrayReadout,
}

/// Readout items, and whether the tray was turned off; once closed, a
/// publish from a tick already in flight adds nothing.
#[derive(Default)]
struct ReadoutItems {
    items: BTreeMap<String, ReadoutItem>,
    closed: bool,
}

impl TrayReadoutSink {
    /// Blocks briefly on each tray thread; call it off the GTK thread.
    pub fn publish(&self, readouts: &[TrayReadout]) {
        let mut guard = self
            .items
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.closed {
            return;
        }
        let items = &mut guard.items;
        items.retain(|key, item| {
            let keep = readouts.iter().any(|readout| &readout.key == key);
            if !keep {
                item.handle.shutdown().wait();
            }
            keep && !item.handle.is_stopped()
        });
        for readout in readouts {
            match items.get_mut(&readout.key) {
                Some(item) if item.readout == *readout => {}
                Some(item) => {
                    let icon = (item.readout.compact != readout.compact
                        || item.readout.icon_label != readout.icon_label)
                        .then(|| icon_for(readout));
                    let applied = readout.clone();
                    item.handle.update(move |tray| {
                        tray.readout = applied;
                        if let Some(icon) = icon {
                            tray.icon = icon;
                        }
                    });
                    item.readout = readout.clone();
                }
                None => {
                    let tray = ReadoutTray {
                        sender: self.sender.clone(),
                        icon: icon_for(readout),
                        readout: readout.clone(),
                    };
                    // A host that rejects the item leaves the readout in the window only.
                    if let Ok(handle) = tray.spawn() {
                        items.insert(
                            readout.key.clone(),
                            ReadoutItem {
                                handle,
                                readout: readout.clone(),
                            },
                        );
                    }
                }
            }
        }
    }

    /// Removes every readout item; later publishes add nothing.
    pub fn close(&self) {
        let mut guard = self
            .items
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.closed = true;
        for item in std::mem::take(&mut guard.items).into_values() {
            item.handle.shutdown().wait();
        }
    }
}

fn icon_for(readout: &TrayReadout) -> Vec<Icon> {
    readout_icon(readout.icon_label, &readout.compact)
        .map(|pixels| Icon {
            width: pixels.width,
            height: pixels.height,
            data: pixels.argb,
        })
        .into_iter()
        .collect()
}

pub(crate) fn unavailable_capability(reason: impl Into<String>) -> CapabilityReport {
    CapabilityReport::new(
        FEATURE_ID,
        CapabilityStatus::Unsupported {
            reason: reason.into(),
        },
        "The optional tray entry is unavailable; the normal window remains fully usable.",
    )
    .with_remediation(
        "Use the normal window. On GNOME, enable an AppIndicator/StatusNotifierItem extension; on other desktops, start an SNI-compatible panel or tray host, then restart Kestrel.",
    )
}

fn send(sender: &Sender<ApplicationCommand>, command: ApplicationCommand) {
    let _ = sender.try_send(command);
}

/// Sends the event's activation token, when the host supplied one, before the
/// command that raises a window or floating surface.
fn send_present(
    sender: &Sender<ApplicationCommand>,
    token: Option<String>,
    command: ApplicationCommand,
) {
    match token {
        Some(token) => {
            log::debug!(target: FEATURE_ID, "A tray event carried an activation token.");
            send(sender, ApplicationCommand::ActivationToken(token));
        }
        None => log::debug!(target: FEATURE_ID, "A tray event carried no activation token."),
    }
    send(sender, command);
}

fn open_item<T: Tray>(sender: &Sender<ApplicationCommand>) -> MenuItem<T> {
    let sender = sender.clone();
    StandardItem {
        label: "Open Kestrel".to_owned(),
        icon_name: "window-new-symbolic".to_owned(),
        activate: Box::new(move |_: &mut T, token| {
            send_present(&sender, token, ApplicationCommand::PresentWindow)
        }),
        ..StandardItem::default()
    }
    .into()
}

/// The keep-awake submenu state pushed to an open tray.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayKeepAwake {
    /// The keep-awake feature runs.
    pub available: bool,
    /// A session holds the inhibitor.
    pub active: bool,
    /// The submenu's label, with the time left while a timed session runs.
    pub label: String,
    /// Orders publishers; `None` only for the state built before any read.
    pub stamp: Option<KeepAwakeStamp>,
}

impl TrayKeepAwake {
    /// Reads the full view model, whose feature list says whether it runs.
    pub fn from_view_model(view_model: &ApplicationViewModel) -> Self {
        let available = view_model
            .features
            .iter()
            .any(|feature| feature.id == QuickToggleId::KeepAwake.feature_id() && feature.running);
        let toggle = view_model
            .quick_toggles
            .iter()
            .find(|toggle| toggle.id == QuickToggleId::KeepAwake);
        Self::from_toggle(available, toggle)
    }

    /// Reads a refreshed keep-awake row, which carries its own availability.
    pub fn from_refreshed(toggle: &QuickToggleViewModel) -> Self {
        Self::from_toggle(toggle.available, Some(toggle))
    }

    fn from_toggle(available: bool, toggle: Option<&QuickToggleViewModel>) -> Self {
        let controls = toggle.and_then(|toggle| toggle.keep_awake.as_ref());
        let active = controls.is_some_and(|controls| controls.session_text.is_some());
        let label = match controls {
            Some(controls) if controls.timed => controls.remaining_words().map_or_else(
                || "Keep awake".to_owned(),
                |words| format!("Keep awake · {words}"),
            ),
            Some(_) if active => "Keep awake · on".to_owned(),
            _ => "Keep awake".to_owned(),
        };
        Self {
            available,
            active,
            label,
            stamp: toggle.and_then(|toggle| toggle.keep_awake_stamp),
        }
    }
}

/// The state the tray last received.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Published {
    state: TrayKeepAwake,
}

/// Accepts a state that is not older, and reports whether the tray must redraw.
fn accept(published: &mut Published, incoming: TrayKeepAwake) -> bool {
    if let (Some(shown), Some(next)) = (published.state.stamp, incoming.stamp) {
        if next < shown {
            return false;
        }
    }
    let unchanged = published.state.available == incoming.available
        && published.state.active == incoming.active
        && published.state.label == incoming.label;
    published.state = incoming;
    !unchanged
}

/// Pushes the keep-awake submenu state to an open tray.
#[derive(Clone)]
pub struct TrayKeepAwakeSink {
    handle: Handle<KestrelTray>,
    /// The state the tray last received.
    published: Arc<Mutex<Published>>,
}

impl TrayKeepAwakeSink {
    /// Skips an update the tray already has or an older state cannot replace.
    pub fn publish(&self, state: TrayKeepAwake) {
        let mut published = self
            .published
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // The lock is held across the update, so the cache and the tray agree.
        if accept(&mut published, state.clone()) {
            self.handle.update(move |tray| tray.keep_awake = state);
        }
    }
}

/// The update item's state pushed to an open tray.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayUpdate {
    pub version: Option<String>,
    pub url: Option<String>,
    /// The item opens the Overview banner instead of the release page.
    pub can_self_update: bool,
}

impl TrayUpdate {
    /// The tray keeps showing the offer after the banner was dismissed.
    pub fn from_view_model(view_model: &ApplicationViewModel) -> Self {
        view_model
            .updates
            .available
            .as_ref()
            .map_or_else(Self::default, |offer| Self {
                version: Some(offer.version.clone()),
                url: Some(offer.url.clone()),
                can_self_update: view_model.updates.can_self_update,
            })
    }
}

/// Pushes the update item to an open tray.
#[derive(Clone)]
pub struct TrayUpdateSink {
    handle: Handle<KestrelTray>,
    published: Arc<Mutex<TrayUpdate>>,
}

impl TrayUpdateSink {
    pub fn publish(&self, state: TrayUpdate) {
        let mut published = self
            .published
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *published == state {
            return;
        }
        *published = state.clone();
        self.handle.update(move |tray| tray.update = state);
    }
}

/// Whether the tray offers its Shelf item.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrayShelf {
    pub available: bool,
}

impl TrayShelf {
    pub fn from_view_model(view_model: &ApplicationViewModel) -> Self {
        Self {
            available: view_model
                .features
                .iter()
                .any(|feature| feature.id == crate::runtime::SHELF_ID && feature.running),
        }
    }
}

/// Pushes the Shelf item's availability to an open tray.
#[derive(Clone)]
pub struct TrayShelfSink {
    handle: Handle<KestrelTray>,
    published: Arc<Mutex<TrayShelf>>,
}

impl TrayShelfSink {
    pub fn publish(&self, state: TrayShelf) {
        let mut published = self
            .published
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *published == state {
            return;
        }
        *published = state;
        self.handle.update(move |tray| tray.shelf = state);
    }
}

/// Whether the tray offers the Window switcher items.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TraySwitcher {
    pub available: bool,
}

impl TraySwitcher {
    pub fn from_view_model(view_model: &ApplicationViewModel) -> Self {
        Self::from_features(&view_model.features)
    }

    /// Reads the feature list, where the switcher is running only on desktops
    /// that expose a window list.
    pub fn from_features(features: &[crate::FeatureViewModel]) -> Self {
        Self {
            available: features
                .iter()
                .any(|feature| feature.id == crate::runtime::WINDOW_SWITCHER_ID && feature.running),
        }
    }
}

/// Pushes the Window switcher items' availability to an open tray.
#[derive(Clone)]
pub struct TraySwitcherSink {
    handle: Handle<KestrelTray>,
    published: Arc<Mutex<TraySwitcher>>,
}

impl TraySwitcherSink {
    pub fn publish(&self, state: TraySwitcher) {
        let mut published = self
            .published
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *published == state {
            return;
        }
        *published = state;
        self.handle.update(move |tray| tray.switcher = state);
    }
}

/// Whether a recording runs or is paused, for the tooltip and stop item.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrayRecording {
    pub phase: TrayRecordingPhase,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TrayRecordingPhase {
    #[default]
    Idle,
    Recording,
    Paused,
}

impl TrayRecording {
    /// Reads the phase a recording view model reports.
    pub fn from_recording(recording: &RecordingViewModel) -> Self {
        Self {
            phase: match recording.controls {
                crate::RecordingControls::Recording { paused: false } => {
                    TrayRecordingPhase::Recording
                }
                crate::RecordingControls::Recording { paused: true } => TrayRecordingPhase::Paused,
                _ => TrayRecordingPhase::Idle,
            },
        }
    }

    /// The tooltip's description; the time lives on the overlay and Overview.
    fn description(self) -> &'static str {
        match self.phase {
            TrayRecordingPhase::Idle => "Open the capability and feature status window.",
            TrayRecordingPhase::Recording => "Recording",
            TrayRecordingPhase::Paused => "Recording paused",
        }
    }
}

/// Pushes the recording tooltip and stop item to an open tray.
#[derive(Clone)]
pub struct TrayRecordingSink {
    handle: Handle<KestrelTray>,
    published: Arc<Mutex<TrayRecording>>,
}

impl TrayRecordingSink {
    /// Skips an update that repeats the phase the tray already shows.
    pub fn publish(&self, state: TrayRecording) {
        let mut published = self
            .published
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *published == state {
            return;
        }
        *published = state;
        self.handle.update(move |tray| tray.recording = state);
    }
}

#[derive(Debug)]
struct KestrelTray {
    sender: Sender<ApplicationCommand>,
    keep_awake: TrayKeepAwake,
    update: TrayUpdate,
    shelf: TrayShelf,
    switcher: TraySwitcher,
    recording: TrayRecording,
    /// The application logo at several panel sizes.
    icons: Vec<Icon>,
    /// The bundled icon theme inside an AppImage mount.
    icon_theme_path: String,
}

/// The icon theme inside an AppImage, when the runtime mounted one.
fn application_icon_theme_path(appdir: Option<&OsStr>) -> String {
    let Some(appdir) = appdir.filter(|value| !value.is_empty()) else {
        return String::new();
    };
    let icons = Path::new(appdir).join("usr/share/icons");
    if icons.is_dir() {
        icons.to_string_lossy().into_owned()
    } else {
        String::new()
    }
}

impl Tray for KestrelTray {
    fn id(&self) -> String {
        kestrel_core::DATA_DIRECTORY_NAME.to_owned()
    }

    fn category(&self) -> Category {
        Category::SystemServices
    }

    fn title(&self) -> String {
        kestrel_core::APPLICATION_NAME.to_owned()
    }

    fn status(&self) -> Status {
        Status::Active
    }

    fn icon_name(&self) -> String {
        APPLICATION_ICON.to_owned()
    }

    fn icon_theme_path(&self) -> String {
        self.icon_theme_path.clone()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icons.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            icon_name: self.icon_name(),
            title: self.title(),
            description: self.recording.description().to_owned(),
            ..ToolTip::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32, token: Option<String>) {
        send_present(&self.sender, token, ApplicationCommand::PresentWindow);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = Vec::new();
        if let Some(stop) = stop_recording_item(&self.sender, &self.recording) {
            items.push(stop);
        }
        items.extend([
            open_item(&self.sender),
            StandardItem {
                label: "Refresh capabilities".to_owned(),
                icon_name: "view-refresh-symbolic".to_owned(),
                activate: Box::new(|tray: &mut Self, _| {
                    send(&tray.sender, ApplicationCommand::RefreshCapabilities)
                }),
                ..StandardItem::default()
            }
            .into(),
            StandardItem {
                label: "Toggle microphone mute".to_owned(),
                icon_name: "audio-input-microphone-symbolic".to_owned(),
                activate: Box::new(|tray: &mut Self, _| {
                    send(
                        &tray.sender,
                        ApplicationCommand::Microphone(
                            kestrel_services::microphone::MicrophoneCommand::ToggleMute,
                        ),
                    )
                }),
                ..StandardItem::default()
            }
            .into(),
        ]);
        if let Some(update) = update_item(&self.sender, &self.update) {
            items.push(update);
        }
        if self.shelf.available {
            let sender = self.sender.clone();
            items.push(
                StandardItem {
                    label: "Shelf".to_owned(),
                    icon_name: "folder-symbolic".to_owned(),
                    activate: Box::new(move |_: &mut Self, token| {
                        send_present(
                            &sender,
                            token,
                            ApplicationCommand::Shelf(ShelfCommand::OpenFloat),
                        )
                    }),
                    ..StandardItem::default()
                }
                .into(),
            );
        }
        if self.switcher.available {
            items.extend(switcher_items(&self.sender, &self.switcher));
        }
        if let Some(keep_awake) = keep_awake_item(&self.sender, &self.keep_awake) {
            items.push(keep_awake);
        }
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Quit".to_owned(),
                icon_name: "application-exit-symbolic".to_owned(),
                activate: Box::new(|tray: &mut Self, _| {
                    send(&tray.sender, ApplicationCommand::Quit)
                }),
                ..StandardItem::default()
            }
            .into(),
        );
        items
    }
}

/// The update item while a newer release is available, whether or not the
/// banner was dismissed. Where Kestrel can update itself it opens the banner;
/// it never starts a download.
fn update_item<T: Tray>(
    sender: &Sender<ApplicationCommand>,
    state: &TrayUpdate,
) -> Option<MenuItem<T>> {
    let version = state.version.as_ref()?;
    let sender = sender.clone();
    let command = update_item_command(state);
    let raises_window = state.can_self_update;
    Some(
        StandardItem {
            label: format!("Update available: {version}"),
            icon_name: "software-update-available-symbolic".to_owned(),
            activate: Box::new(move |_: &mut T, token| {
                if raises_window {
                    send_present(&sender, token, command.clone());
                } else {
                    send(&sender, command.clone());
                }
            }),
            ..StandardItem::default()
        }
        .into(),
    )
}

fn update_item_command(state: &TrayUpdate) -> ApplicationCommand {
    if state.can_self_update {
        ApplicationCommand::Focus(FocusTarget::Overview)
    } else {
        ApplicationCommand::OpenUri(state.url.clone().unwrap_or_default())
    }
}

/// The Window switcher items, while its feature runs and a window list exists.
fn switcher_items<T: Tray>(
    sender: &Sender<ApplicationCommand>,
    state: &TraySwitcher,
) -> Vec<MenuItem<T>> {
    if !state.available {
        return Vec::new();
    }
    [
        (
            "Window switcher",
            ApplicationCommand::Focus(FocusTarget::WindowSwitcher),
        ),
        (
            "Window switcher (all windows)",
            ApplicationCommand::Focus(FocusTarget::WindowSwitcherAll),
        ),
    ]
    .into_iter()
    .map(|(label, command)| {
        let sender = sender.clone();
        StandardItem {
            label: label.to_owned(),
            icon_name: "view-grid-symbolic".to_owned(),
            activate: Box::new(move |_: &mut T, token| {
                send_present(&sender, token, command.clone())
            }),
            ..StandardItem::default()
        }
        .into()
    })
    .collect()
}

/// The keep-awake presets and Stop, while its feature runs.
fn keep_awake_item<T: Tray>(
    sender: &Sender<ApplicationCommand>,
    state: &TrayKeepAwake,
) -> Option<MenuItem<T>> {
    if !state.available {
        return None;
    }
    let mut submenu = KEEP_AWAKE_PRESETS
        .into_iter()
        .map(|duration| {
            let sender = sender.clone();
            MenuItem::from(StandardItem {
                label: duration.label(),
                activate: Box::new(move |_: &mut T, _| {
                    send(
                        &sender,
                        ApplicationCommand::KeepAwake(KeepAwakeCommand::Start(duration)),
                    )
                }),
                ..StandardItem::default()
            })
        })
        .collect::<Vec<_>>();
    submenu.push(MenuItem::Separator);
    let stop_sender = sender.clone();
    submenu.push(
        StandardItem {
            label: "Stop keeping awake".to_owned(),
            enabled: state.active,
            icon_name: "media-playback-stop-symbolic".to_owned(),
            activate: Box::new(move |_: &mut T, _| {
                send(
                    &stop_sender,
                    ApplicationCommand::KeepAwake(KeepAwakeCommand::Stop),
                )
            }),
            ..StandardItem::default()
        }
        .into(),
    );
    Some(
        Submenu {
            label: state.label.clone(),
            icon_name: "preferences-desktop-screensaver-symbolic".to_owned(),
            submenu,
            ..Submenu::default()
        }
        .into(),
    )
}

/// Stops and saves the running recording; absent while none runs.
fn stop_recording_item<T: Tray>(
    sender: &Sender<ApplicationCommand>,
    state: &TrayRecording,
) -> Option<MenuItem<T>> {
    if state.phase == TrayRecordingPhase::Idle {
        return None;
    }
    let sender = sender.clone();
    Some(
        StandardItem {
            label: "Stop recording".to_owned(),
            icon_name: "media-playback-stop-symbolic".to_owned(),
            activate: Box::new(move |_: &mut T, _| {
                send(
                    &sender,
                    ApplicationCommand::Recording(RecordingCommand::Request(
                        RecordingRequest::Stop,
                    )),
                )
            }),
            ..StandardItem::default()
        }
        .into(),
    )
}

/// A tray item whose icon shows one readout's label and value.
#[derive(Debug)]
struct ReadoutTray {
    sender: Sender<ApplicationCommand>,
    readout: TrayReadout,
    icon: Vec<Icon>,
}

impl ReadoutTray {
    fn reading(&self) -> String {
        format!("{} {}", self.readout.label, self.readout.value)
    }
}

impl Tray for ReadoutTray {
    fn id(&self) -> String {
        format!("{}-{}", kestrel_core::DATA_DIRECTORY_NAME, self.readout.key)
    }

    fn category(&self) -> Category {
        Category::Hardware
    }

    fn title(&self) -> String {
        self.reading()
    }

    fn status(&self) -> Status {
        Status::Active
    }

    /// Hosts prefer a named icon, so none is set and the readout pixmap shows.
    fn icon_name(&self) -> String {
        String::new()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icon.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            icon_name: APPLICATION_ICON.to_owned(),
            title: self.reading(),
            description: self.readout.detail.clone(),
            ..ToolTip::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32, token: Option<String>) {
        send_present(&self.sender, token, ApplicationCommand::PresentWindow);
    }

    /// Hosts without tooltips still show the full reading here.
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = vec![
            StandardItem {
                label: self.reading(),
                enabled: false,
                ..StandardItem::default()
            }
            .into(),
        ];
        if !self.readout.detail.is_empty() {
            items.push(
                StandardItem {
                    label: self.readout.detail.clone(),
                    enabled: false,
                    ..StandardItem::default()
                }
                .into(),
            );
        }
        items.push(MenuItem::Separator);
        items.push(open_item(&self.sender));
        items
    }
}

#[cfg(test)]
mod tests {
    use kestrel_core::CapabilityStatus;

    use super::{
        FEATURE_ID, KestrelTray, Published, StatusNotifierIntegration, TrayKeepAwake,
        TrayRecording, TrayRecordingPhase, TraySwitcher, TrayUpdate, accept,
        application_icon_theme_path, send_present, stop_recording_item, switcher_items,
        unavailable_capability, update_item_command,
    };
    use crate::view_model::{
        CapabilityStatusViewModel, CapabilityViewModel, FeatureLifecycleViewModel,
        ResourceCostViewModel,
    };
    use crate::{ApplicationCommand, FeatureViewModel, FocusTarget, KeepAwakeStamp};
    use ksni::{MenuItem, Tray};
    use std::{
        ffi::OsStr,
        io::{Read, Seek, SeekFrom},
        time::{Duration, Instant},
    };

    fn stamp(revision: u64, observed_at: u64) -> Option<KeepAwakeStamp> {
        Some(KeepAwakeStamp {
            revision,
            observed_at: Duration::from_secs(observed_at),
        })
    }

    fn state(active: bool, revision: u64, observed_at: u64) -> TrayKeepAwake {
        TrayKeepAwake {
            available: true,
            active,
            label: if active {
                "Keep awake · 30 min left".to_owned()
            } else {
                "Keep awake".to_owned()
            },
            stamp: stamp(revision, observed_at),
        }
    }

    #[test]
    fn the_tray_only_adds_an_icon_theme_when_the_appimage_has_one() {
        assert_eq!(application_icon_theme_path(None), "");
        assert_eq!(application_icon_theme_path(Some(OsStr::new(""))), "");
        assert_eq!(
            application_icon_theme_path(Some(OsStr::new("/does/not/exist"))),
            ""
        );
        let appdir = tempfile::TempDir::new().expect("temporary appdir");
        let icons = appdir.path().join("usr/share/icons");
        std::fs::create_dir_all(icons.join("hicolor/scalable/apps")).expect("icon theme");
        assert_eq!(
            application_icon_theme_path(Some(appdir.path().as_os_str())),
            icons.display().to_string()
        );
    }

    #[test]
    fn an_older_tick_state_does_not_replace_a_newer_stop() {
        let mut published = Published::default();
        assert!(accept(&mut published, state(false, 2, 200)));

        assert!(!accept(&mut published, state(true, 1, 100)));

        assert!(!published.state.active);
        assert_eq!(published.state.stamp, stamp(2, 200));
    }

    #[test]
    fn a_newer_stamp_with_the_same_state_updates_without_a_redraw() {
        let mut published = Published::default();
        assert!(accept(&mut published, state(true, 1, 100)));

        assert!(!accept(&mut published, state(true, 2, 200)));

        assert_eq!(published.state.stamp, stamp(2, 200));
    }

    #[test]
    fn a_changed_newer_state_reaches_the_tray() {
        let mut published = Published::default();
        assert!(accept(&mut published, state(true, 1, 100)));

        assert!(accept(&mut published, state(false, 2, 200)));

        assert!(!published.state.active);
        assert_eq!(published.state.label, "Keep awake");
    }

    #[test]
    fn a_tray_present_without_a_host_token_sends_only_the_present() {
        let (sender, receiver) = async_channel::unbounded();

        send_present(&sender, None, ApplicationCommand::PresentWindow);

        assert!(matches!(
            receiver.try_recv(),
            Ok(ApplicationCommand::PresentWindow)
        ));
        assert!(receiver.try_recv().is_err());

        send_present(
            &sender,
            Some("token-1".to_owned()),
            ApplicationCommand::PresentWindow,
        );

        assert!(matches!(
            receiver.try_recv(),
            Ok(ApplicationCommand::ActivationToken(token)) if token == "token-1"
        ));
        assert!(matches!(
            receiver.try_recv(),
            Ok(ApplicationCommand::PresentWindow)
        ));
        assert!(receiver.try_recv().is_err());
    }

    const TRAY_BUS_CHILD_TEST: &str =
        "status_notifier::tests::a_late_host_token_child_runs_the_real_tray";

    fn activate_message(service: &str) -> zbus::Message {
        zbus::Message::method_call("/StatusNotifierItem", "Activate")
            .and_then(|builder| builder.destination(service))
            .and_then(|builder| builder.interface("org.kde.StatusNotifierItem"))
            .and_then(|builder| builder.with_flags(zbus::message::Flags::NoReplyExpected))
            .and_then(|builder| builder.build(&(0_i32, 0_i32)))
            .expect("build the Activate call")
    }

    fn receive_before(
        receiver: &async_channel::Receiver<ApplicationCommand>,
        deadline: Instant,
    ) -> Option<ApplicationCommand> {
        loop {
            match receiver.try_recv() {
                Ok(command) => return Some(command),
                Err(async_channel::TryRecvError::Empty) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return None;
                    }
                    std::thread::sleep((deadline - now).min(Duration::from_millis(5)));
                }
                Err(async_channel::TryRecvError::Closed) => return None,
            }
        }
    }

    fn read_child_output(file: &mut std::fs::File) -> String {
        file.seek(SeekFrom::Start(0))
            .expect("rewind the child output");
        let mut output = String::new();
        file.read_to_string(&mut output)
            .expect("read the child output");
        output
    }

    #[test]
    fn a_late_host_token_reaches_the_first_present_from_the_real_tray() {
        use std::{
            process::{Command, Stdio},
            sync::{Arc, Mutex},
        };

        use kestrel_platform::test_bus::PrivateBus;

        struct FakeWatcher {
            registered: Arc<Mutex<Vec<String>>>,
        }

        #[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
        impl FakeWatcher {
            fn register_status_notifier_item(&self, service: &str) -> zbus::fdo::Result<()> {
                self.registered
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(service.to_owned());
                Ok(())
            }

            fn register_status_notifier_host(&self, _service: &str) -> zbus::fdo::Result<()> {
                Ok(())
            }

            #[zbus(property)]
            fn is_status_notifier_host_registered(&self) -> bool {
                true
            }

            #[zbus(property)]
            fn registered_status_notifier_items(&self) -> Vec<String> {
                self.registered
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone()
            }

            #[zbus(property)]
            fn protocol_version(&self) -> i32 {
                0
            }
        }

        let registered = Arc::new(Mutex::new(Vec::new()));
        let Some(bus) = PrivateBus::start("org.kde.StatusNotifierWatcher", move |builder| {
            builder.serve_at("/StatusNotifierWatcher", FakeWatcher { registered })
        }) else {
            return;
        };

        let mut stdout = tempfile::tempfile().expect("capture the child stdout");
        let mut stderr = tempfile::tempfile().expect("capture the child stderr");
        let mut child = Command::new(std::env::current_exe().expect("the test executable"))
            .args([
                "--exact",
                TRAY_BUS_CHILD_TEST,
                "--include-ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .env("KESTREL_TRAY_BUS_CHILD", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::from(
                stdout.try_clone().expect("duplicate the child stdout"),
            ))
            .stderr(Stdio::from(
                stderr.try_clone().expect("duplicate the child stderr"),
            ))
            .spawn()
            .expect("start the tray child test");

        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(status) = child.try_wait().expect("wait for the tray child test") {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let stdout = read_child_output(&mut stdout);
                let stderr = read_child_output(&mut stderr);
                panic!(
                    "the tray child test did not finish within 20 seconds\nstdout:\n{stdout}\nstderr:\n{stderr}"
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let stdout = read_child_output(&mut stdout);
        let stderr = read_child_output(&mut stderr);
        assert!(
            status.success(),
            "the tray child test failed ({status})\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            stdout.contains(TRAY_BUS_CHILD_TEST) && stdout.contains("1 passed"),
            "the tray child test did not run and pass\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }

    #[test]
    #[ignore = "runs only as the child of a_late_host_token_reaches_the_first_present_from_the_real_tray"]
    fn a_late_host_token_child_runs_the_real_tray() {
        assert_eq!(
            std::env::var("KESTREL_TRAY_BUS_CHILD").as_deref(),
            Ok("1"),
            "run only as the child of a_late_host_token_reaches_the_first_present_from_the_real_tray"
        );
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .expect("the parent supplies the private bus address");

        let (sender, receiver) = async_channel::unbounded();
        let integration = StatusNotifierIntegration::start(sender);
        assert!(
            matches!(integration.capability().status, CapabilityStatus::Supported),
            "the tray must register with the fake watcher"
        );

        let connection = zbus::blocking::connection::Builder::address(address.as_str())
            .and_then(|builder| builder.build())
            .expect("connect to the private bus");
        let watcher = zbus::blocking::Proxy::new(
            &connection,
            "org.kde.StatusNotifierWatcher",
            "/StatusNotifierWatcher",
            "org.kde.StatusNotifierWatcher",
        )
        .expect("the fake watcher proxy");
        let registered: Vec<String> = watcher
            .get_property("RegisteredStatusNotifierItems")
            .expect("read the registered StatusNotifierItems");
        let service_name = registered
            .last()
            .cloned()
            .expect("the tray must register with the fake watcher");

        connection
            .send(&activate_message(&service_name))
            .expect("send the first Activate without waiting");
        std::thread::sleep(Duration::from_millis(5));
        connection
            .call_method(
                Some(service_name.as_str()),
                "/StatusNotifierItem",
                Some("org.kde.StatusNotifierItem"),
                "ProvideXdgActivationToken",
                &("token-1",),
            )
            .expect("the host provides the late token");

        let deadline = Instant::now() + Duration::from_secs(1);
        assert_eq!(
            receive_before(&receiver, deadline),
            Some(ApplicationCommand::ActivationToken("token-1".to_owned())),
            "the late token must reach the controller before the present command"
        );
        assert_eq!(
            receive_before(&receiver, deadline),
            Some(ApplicationCommand::PresentWindow),
            "the first click must present after its token"
        );
        assert!(
            receiver.try_recv().is_err(),
            "the first click must send no further commands"
        );

        let second_started = Instant::now();
        connection
            .send(&activate_message(&service_name))
            .expect("send the second Activate without a token");
        let second_present = receive_before(&receiver, second_started + Duration::from_secs(1));
        let elapsed = second_started.elapsed();
        assert_eq!(
            second_present,
            Some(ApplicationCommand::PresentWindow),
            "a click without a host token must not reuse the previous token"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "a click without a token took {elapsed:?}"
        );
        assert!(
            receiver.try_recv().is_err(),
            "the second click must send no further commands"
        );
    }

    #[test]
    fn the_update_item_opens_the_overview_banner_when_the_appimage_can_install() {
        let state = TrayUpdate {
            version: Some("0.6.0".to_owned()),
            url: Some("https://example.invalid/release".to_owned()),
            can_self_update: true,
        };
        assert_eq!(
            update_item_command(&state),
            ApplicationCommand::Focus(FocusTarget::Overview)
        );

        let state = TrayUpdate {
            can_self_update: false,
            ..state
        };
        assert_eq!(
            update_item_command(&state),
            ApplicationCommand::OpenUri("https://example.invalid/release".to_owned())
        );
    }

    #[test]
    fn the_tray_stop_item_and_tooltip_follow_the_recording_phase() {
        let (sender, _receiver) = async_channel::unbounded();
        let idle = TrayRecording::default();
        assert!(stop_recording_item::<KestrelTray>(&sender, &idle).is_none());
        assert_eq!(
            idle.description(),
            "Open the capability and feature status window."
        );

        let running = TrayRecording {
            phase: TrayRecordingPhase::Recording,
        };
        let item = stop_recording_item::<KestrelTray>(&sender, &running).expect("stop item");
        assert!(matches!(
            item,
            MenuItem::Standard(item) if item.label == "Stop recording"
        ));
        assert_eq!(running.description(), "Recording");

        let paused = TrayRecording {
            phase: TrayRecordingPhase::Paused,
        };
        assert!(stop_recording_item::<KestrelTray>(&sender, &paused).is_some());
        assert_eq!(paused.description(), "Recording paused");
    }

    #[test]
    fn tray_switcher_availability_follows_the_running_feature() {
        let feature = |running: bool| FeatureViewModel {
            id: crate::runtime::WINDOW_SWITCHER_ID.to_owned(),
            label: "Window switcher".to_owned(),
            registered: true,
            enabled: running,
            available: true,
            running,
            configurable: true,
            cost: ResourceCostViewModel {
                idle: kestrel_core::CostLevel::None,
                polling: kestrel_core::CostLevel::None,
            },
            lifecycle: FeatureLifecycleViewModel::Running,
            capability: CapabilityViewModel {
                status: CapabilityStatusViewModel::from(&CapabilityStatus::Supported),
                summary: "Supported.".to_owned(),
                selected_backend: None,
                remediation: None,
            },
        };
        assert!(TraySwitcher::from_features(&[feature(true)]).available);
        assert!(!TraySwitcher::from_features(&[feature(false)]).available);
    }

    fn tray_with_switcher(
        sender: &async_channel::Sender<ApplicationCommand>,
        switcher: TraySwitcher,
    ) -> KestrelTray {
        KestrelTray {
            sender: sender.clone(),
            keep_awake: TrayKeepAwake::default(),
            update: TrayUpdate::default(),
            shelf: crate::TrayShelf::default(),
            switcher,
            recording: TrayRecording::default(),
            icons: Vec::new(),
            icon_theme_path: String::new(),
        }
    }

    fn standard_labels(items: &[MenuItem<KestrelTray>]) -> Vec<&str> {
        items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Standard(item) => Some(item.label.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn tray_switcher_items_appear_while_running_and_deny_when_off() {
        let (sender, _receiver) = async_channel::unbounded();
        let running = tray_with_switcher(&sender, TraySwitcher { available: true });
        let menu = running.menu();
        let labels = standard_labels(&menu);
        assert!(labels.contains(&"Window switcher"), "{labels:?}");
        assert!(
            labels.contains(&"Window switcher (all windows)"),
            "{labels:?}"
        );

        let off = tray_with_switcher(&sender, TraySwitcher { available: false });
        let menu = off.menu();
        let labels = standard_labels(&menu);
        assert!(!labels.contains(&"Window switcher"), "{labels:?}");
        assert!(
            !labels.contains(&"Window switcher (all windows)"),
            "{labels:?}"
        );
    }

    #[test]
    fn tray_switcher_items_send_the_switcher_command_and_token() {
        let (sender, receiver) = async_channel::unbounded();
        let mut tray = tray_with_switcher(&sender, TraySwitcher { available: true });
        let items = switcher_items::<KestrelTray>(&sender, &tray.switcher)
            .into_iter()
            .map(|item| match item {
                MenuItem::Standard(item) => item,
                other => panic!("unexpected menu item {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].label, "Window switcher");
        assert_eq!(items[1].label, "Window switcher (all windows)");

        (items[0].activate)(&mut tray, Some("token-1".to_owned()));
        assert_eq!(
            receiver.try_recv(),
            Ok(ApplicationCommand::ActivationToken("token-1".to_owned()))
        );
        assert_eq!(
            receiver.try_recv(),
            Ok(ApplicationCommand::Focus(FocusTarget::WindowSwitcher))
        );

        (items[1].activate)(&mut tray, None);
        assert_eq!(
            receiver.try_recv(),
            Ok(ApplicationCommand::Focus(FocusTarget::WindowSwitcherAll))
        );
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn unavailable_tray_keeps_the_normal_window_as_remediation() {
        let report = unavailable_capability("No tray host is available.");

        assert_eq!(report.feature_id, FEATURE_ID);
        assert!(matches!(
            report.status,
            CapabilityStatus::Unsupported { .. }
        ));
        assert!(
            report
                .remediation
                .as_deref()
                .is_some_and(|message| message.contains("GNOME"))
        );
    }
}
