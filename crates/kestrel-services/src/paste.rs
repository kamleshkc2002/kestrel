//! One paste of a staged history entry into the previously focused application.
//!
//! The operation stages an entry on the clipboard, then waits for held modifiers
//! to be released while the window keeps the focus, then for the window to lose
//! focus before sending a single keystroke. The provider receives only the key
//! combination.

use std::time::{Duration, Instant};

use kestrel_core::{ClipboardPasteKeys, DEFAULT_SNIPPET_CONTENT_BYTES, PasteKeyOverride};
use kestrel_platform::clipboard::{
    ClipboardBackend, ClipboardError, ClipboardErrorKind, OwnedSelection, SelectionReadWatch,
};
use kestrel_platform::snippets::{InsertionBackend, InsertionProvider};

use crate::clipboard::Unlogged;

pub const DEFAULT_FOCUS_TIMEOUT: Duration = Duration::from_secs(2);
pub const DEFAULT_MODIFIER_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the worker waits for the paste target before using the default.
pub const DEFAULT_TARGET_TIMEOUT: Duration = Duration::from_millis(500);
/// How long a plain-text paste waits for the destination to read the staged
/// selection before restoring the previous clipboard anyway. Backends that
/// cannot observe reads always wait this long.
pub const DEFAULT_RESTORE_TIMEOUT: Duration = Duration::from_millis(400);

/// Application IDs that paste with Ctrl+Shift+V, from Wayland `app_id` and X11
/// `WM_CLASS` values. Matching is case-insensitive, so `XTerm` needs no separate
/// entry.
pub const TERMINAL_APP_IDS: [&str; 17] = [
    "com.system76.CosmicTerm",
    "org.gnome.Console",
    "kgx",
    "org.gnome.Ptyxis",
    "org.gnome.Terminal",
    "gnome-terminal-server",
    "org.kde.konsole",
    "konsole",
    "kitty",
    "Alacritty",
    "foot",
    "footclient",
    "org.wezfurlong.wezterm",
    "com.mitchellh.ghostty",
    "com.gexperts.Tilix",
    "tilix",
    "xterm",
];

/// Supplies the application ID that will receive a paste.
///
/// The clipboard worker calls this on a disposable thread after the focus
/// handoff is ready and before it sends the chord. Implementations must not
/// read window titles.
pub trait PasteTargetSource: Send {
    /// The active application's ID, when the session exposes it.
    fn active_app_id(&mut self) -> Option<String>;

    /// A fresh source for one lookup, sharing any release channel a test needs.
    fn clone_source(&self) -> Box<dyn PasteTargetSource>;
}

/// The chord a paste sends: a user rule, then a known terminal, then the default.
///
/// `type_text` is a global-only method, so it is never returned from a rule.
pub fn paste_keys_for_app(
    app_id: Option<&str>,
    overrides: &[PasteKeyOverride],
    default: ClipboardPasteKeys,
) -> ClipboardPasteKeys {
    let Some(app_id) = app_id.map(str::trim).filter(|app_id| !app_id.is_empty()) else {
        return default;
    };
    if let Some(rule) = overrides
        .iter()
        .find(|rule| rule.app_id.trim().eq_ignore_ascii_case(app_id))
    {
        return rule.keys;
    }
    if TERMINAL_APP_IDS
        .iter()
        .any(|terminal| terminal.eq_ignore_ascii_case(app_id))
    {
        return ClipboardPasteKeys::CtrlShiftV;
    }
    default
}

/// How long the operation waits and what it sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteSettings {
    pub keys: ClipboardPasteKeys,
    /// Per-application rules captured when the paste started.
    pub paste_key_overrides: Vec<PasteKeyOverride>,
    pub focus_timeout: Duration,
    pub modifier_timeout: Duration,
    pub max_image_bytes: usize,
    pub max_file_entries: usize,
    /// The largest text a typed paste will type.
    pub type_text_max_bytes: usize,
}

impl Default for PasteSettings {
    fn default() -> Self {
        Self {
            keys: ClipboardPasteKeys::CtrlV,
            paste_key_overrides: Vec::new(),
            focus_timeout: DEFAULT_FOCUS_TIMEOUT,
            modifier_timeout: DEFAULT_MODIFIER_TIMEOUT,
            max_image_bytes: super::clipboard::DEFAULT_MAX_IMAGE_BYTES,
            max_file_entries: super::clipboard::DEFAULT_MAX_FILE_ENTRIES,
            type_text_max_bytes: DEFAULT_SNIPPET_CONTENT_BYTES as usize,
        }
    }
}

/// What the application observes each tick while a paste waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PasteObservation {
    /// No Kestrel window holds the focus any more.
    pub focus_released: bool,
    /// No shift, control, alt, or super key is held.
    pub modifiers_released: bool,
}

/// Why the shared handoff stopped before the caller could act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffAbandonReason {
    FocusTimeout,
    ModifiersHeld,
}

/// The modifier and focus wait shared by paste and snippet insertion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffStage {
    WaitingForModifiers,
    WaitingForFocus,
    Ready,
    Abandoned(HandoffAbandonReason),
}

impl HandoffStage {
    pub const fn is_ready(self) -> bool {
        matches!(self, Self::Ready)
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Abandoned(_))
    }
}

/// Bounded wait: modifiers clear while Kestrel keeps the focus, then the focus
/// must leave before the caller sends anything.
#[derive(Debug, Clone, Copy)]
pub struct FocusHandoff {
    stage: HandoffStage,
    focus_timeout: Duration,
    modifier_timeout: Duration,
    deadline: Instant,
}

impl FocusHandoff {
    pub fn new(now: Instant, modifier_timeout: Duration, focus_timeout: Duration) -> Self {
        Self {
            stage: HandoffStage::WaitingForModifiers,
            focus_timeout,
            modifier_timeout,
            deadline: now + modifier_timeout,
        }
    }

    pub const fn stage(&self) -> HandoffStage {
        self.stage
    }

    /// Waits again after a ready handoff when the target lookup observed the
    /// focus or modifiers change, using the original timeouts.
    fn rearm(&mut self, now: Instant, observation: PasteObservation) -> HandoffStage {
        if observation.modifiers_released {
            self.stage = HandoffStage::WaitingForFocus;
            self.deadline = now + self.focus_timeout;
        } else {
            self.stage = HandoffStage::WaitingForModifiers;
            self.deadline = now + self.modifier_timeout;
        }
        self.stage
    }

    pub fn advance(&mut self, now: Instant, observation: PasteObservation) -> HandoffStage {
        match self.stage {
            HandoffStage::WaitingForModifiers => {
                if now >= self.deadline {
                    self.stage = HandoffStage::Abandoned(HandoffAbandonReason::ModifiersHeld);
                } else if observation.modifiers_released {
                    self.stage = HandoffStage::WaitingForFocus;
                    self.deadline = now + self.focus_timeout;
                }
            }
            HandoffStage::WaitingForFocus => {
                if now >= self.deadline {
                    self.stage = HandoffStage::Abandoned(HandoffAbandonReason::FocusTimeout);
                } else if observation.focus_released {
                    self.stage = HandoffStage::Ready;
                }
            }
            HandoffStage::Ready | HandoffStage::Abandoned(_) => {}
        }
        self.stage
    }
}

/// Why the operation stopped without a keystroke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteAbandonReason {
    /// The window kept the focus for the whole bound.
    FocusTimeout,
    /// Modifier keys were still held when the bound ran out.
    ModifiersHeld,
    /// Another copy replaced the staged selection, so nothing was typed.
    ClipboardChanged,
    /// The clipboard could not be read to confirm the staged selection.
    ClipboardUnreadable,
    /// The backend cannot report selection contents.
    ClipboardReadUnsupported,
    /// A privacy wipe or history stop ended the paste.
    Wiped,
}

impl PasteAbandonReason {
    pub const fn message(self) -> &'static str {
        match self {
            Self::FocusTimeout => "The window kept the focus, so nothing was pasted.",
            Self::ModifiersHeld => "Modifier keys were still held, so nothing was pasted.",
            Self::ClipboardChanged => {
                "The clipboard changed before the paste, so nothing was typed; the newer copy is \
                 untouched."
            }
            Self::ClipboardUnreadable => {
                "The clipboard could not be read to confirm the paste, so nothing was typed."
            }
            Self::ClipboardReadUnsupported => {
                "This clipboard backend cannot report its contents, so the paste was not sent."
            }
            Self::Wiped => "The clipboard was wiped, so nothing was pasted.",
        }
    }
}

/// Why the provider could not deliver the paste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteFailure {
    pub provider: Option<InsertionProvider>,
    pub message: String,
    typed: bool,
}

impl PasteFailure {
    pub fn new(provider: Option<InsertionProvider>, message: String) -> Self {
        Self {
            provider,
            message,
            typed: false,
        }
    }

    /// A failure while typing the entry's text.
    pub fn typing(provider: Option<InsertionProvider>, message: String) -> Self {
        Self {
            provider,
            message,
            typed: true,
        }
    }

    pub fn message(&self) -> String {
        let action = if self.typed {
            "Typing the text failed"
        } else {
            "The paste keystroke failed"
        };
        format!("{action}: {}", self.message)
    }
}

/// The operation's typed lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteStage {
    /// A chord paste put the entry on the clipboard; the window still holds focus.
    Staged,
    /// A typed paste holds the text; the window still holds focus.
    Prepared,
    /// The shortcut's modifiers must clear while the window keeps the focus.
    WaitingForModifiers,
    /// The window may hide now; the previous application has to take the focus.
    WaitingForFocus,
    Sending,
    /// The paste shortcut was sent, with the keys that were used.
    Done(ClipboardPasteKeys),
    /// The entry's text was typed.
    Typed,
    Abandoned(PasteAbandonReason),
    Failed(PasteFailure),
}

impl PasteStage {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Done(_) | Self::Typed | Self::Abandoned(_) | Self::Failed(_)
        )
    }

    /// Compact number used to detect snapshot changes.
    pub const fn code(&self) -> u8 {
        match self {
            Self::Staged | Self::Prepared => 1,
            Self::WaitingForModifiers => 2,
            Self::WaitingForFocus => 3,
            Self::Sending => 4,
            Self::Done(_) => 5,
            Self::Abandoned(_) => 6,
            Self::Failed(_) => 7,
            Self::Typed => 8,
        }
    }

    /// What the window says about the operation, when it says anything.
    pub fn message(&self) -> Option<String> {
        match self {
            Self::Staged | Self::Prepared | Self::Sending => None,
            Self::WaitingForFocus => Some("Paste: waiting for the window to lose focus".to_owned()),
            Self::WaitingForModifiers => {
                Some("Paste: waiting for modifier keys to be released".to_owned())
            }
            Self::Done(keys) => Some(format!(
                "Pasted into the previous application with {}",
                keys.label()
            )),
            Self::Typed => Some("Typed into the previous application".to_owned()),
            Self::Abandoned(reason) => Some(reason.message().to_owned()),
            Self::Failed(failure) => Some(failure.message()),
        }
    }
}

/// What a paste will deliver once the handoff is ready.
#[derive(Debug, Clone)]
enum PastePayload {
    /// A staged selection the paste shortcut will act on.
    Staged(OwnedSelection),
    /// The entry's text, typed directly.
    Typed(Unlogged<String>),
    /// A wipe dropped the payload; nothing more can be delivered.
    Cleared,
}

/// A single paste; a terminal operation never sends a second keystroke.
#[derive(Debug, Clone)]
pub struct PasteOperation {
    item_id: u64,
    payload: PastePayload,
    stage: PasteStage,
    settings: PasteSettings,
    /// The chord chosen when the paste started; never rewritten by delivery.
    default_keys: ClipboardPasteKeys,
    handoff: FocusHandoff,
    /// Worker-assigned revision used to drop a stale target reply.
    generation: u64,
    /// When a pending target lookup falls back to the default.
    target_deadline: Option<Instant>,
    /// Keys and target chosen by a reply or deadline, waiting for focus and
    /// modifiers to clear again.
    pending_delivery: Option<ClipboardPasteKeys>,
    /// Read watch for a plain-text paste's staged selection, when the backend
    /// reports reads.
    restore_watch: Option<SelectionReadWatch>,
    /// Reads observed just before the keystroke was sent; later reads come
    /// from the destination application.
    restore_baseline: Option<u64>,
}

impl PasteOperation {
    /// Starts the bounded wait for a paste shortcut; the caller hides its window
    /// once the modifiers clear.
    pub fn staged(
        item_id: u64,
        staged: OwnedSelection,
        settings: PasteSettings,
        now: Instant,
    ) -> Self {
        Self::staged_inner(item_id, staged, settings, now, None)
    }

    /// Starts a plain-text paste whose staged selection is watched for the
    /// destination's first read, so the caller can restore the clipboard.
    pub fn staged_observing_reads(
        item_id: u64,
        staged: OwnedSelection,
        watch: SelectionReadWatch,
        settings: PasteSettings,
        now: Instant,
    ) -> Self {
        Self::staged_inner(item_id, staged, settings, now, Some(watch))
    }

    fn staged_inner(
        item_id: u64,
        staged: OwnedSelection,
        settings: PasteSettings,
        now: Instant,
        watch: Option<SelectionReadWatch>,
    ) -> Self {
        let default_keys = settings.keys;
        let handoff = FocusHandoff::new(now, settings.modifier_timeout, settings.focus_timeout);
        Self {
            item_id,
            payload: PastePayload::Staged(staged),
            stage: PasteStage::Staged,
            settings,
            default_keys,
            handoff,
            generation: 0,
            target_deadline: None,
            pending_delivery: None,
            restore_watch: watch,
            restore_baseline: None,
        }
    }

    /// Starts the bounded wait for typing `text`; the clipboard stays untouched.
    pub fn typed(
        item_id: u64,
        text: Unlogged<String>,
        settings: PasteSettings,
        now: Instant,
    ) -> Self {
        let default_keys = settings.keys;
        let handoff = FocusHandoff::new(now, settings.modifier_timeout, settings.focus_timeout);
        Self {
            item_id,
            payload: PastePayload::Typed(text),
            stage: PasteStage::Prepared,
            settings,
            default_keys,
            handoff,
            generation: 0,
            target_deadline: None,
            pending_delivery: None,
            restore_watch: None,
            restore_baseline: None,
        }
    }

    pub fn item_id(&self) -> u64 {
        self.item_id
    }

    pub fn stage(&self) -> &PasteStage {
        &self.stage
    }

    pub fn is_terminal(&self) -> bool {
        self.stage.is_terminal()
    }

    /// Whether this operation sends a chord rather than typing.
    pub fn is_chord(&self) -> bool {
        matches!(self.payload, PastePayload::Staged(_))
    }

    /// The chord chosen when this paste started.
    pub fn default_keys(&self) -> ClipboardPasteKeys {
        self.default_keys
    }

    /// Rules and default captured when this paste started.
    pub fn target_keys(&self, app_id: Option<&str>) -> ClipboardPasteKeys {
        paste_keys_for_app(
            app_id,
            &self.settings.paste_key_overrides,
            self.default_keys,
        )
    }

    /// The worker revision that tags a target lookup for this paste.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Reads observed just before this paste's keystroke was sent, if a
    /// keystroke was sent for a watched selection.
    pub fn restore_baseline(&self) -> Option<u64> {
        self.restore_baseline
    }

    pub fn set_generation(&mut self, generation: u64) {
        self.generation = generation;
    }

    /// Whether a target lookup has started and not yet fallen back or replied.
    pub fn awaiting_target(&self) -> bool {
        self.target_deadline.is_some()
    }

    /// When a pending target lookup falls back to the default.
    pub fn target_deadline(&self) -> Option<Instant> {
        self.target_deadline
    }

    /// Starts the one target lookup for this paste.
    ///
    /// The worker starts the lookup thread and later calls [`Self::deliver_chord`]
    /// with the reply or the default at the deadline.
    pub fn begin_target_lookup(&mut self, deadline: Instant, generation: u64) -> bool {
        if self.stage.is_terminal() || !self.is_chord() || self.target_deadline.is_some() {
            return false;
        }
        self.target_deadline = Some(deadline);
        self.generation = generation;
        true
    }

    /// The staged selection, absent for a typed paste.
    pub fn staged_selection(&self) -> Option<&OwnedSelection> {
        match &self.payload {
            PastePayload::Staged(staged) => Some(staged),
            PastePayload::Typed(_) | PastePayload::Cleared => None,
        }
    }

    /// Ends the operation without delivering anything.
    pub fn fail(&mut self, failure: PasteFailure) {
        if !self.is_terminal() {
            self.stage = PasteStage::Failed(failure);
            self.payload = PastePayload::Cleared;
            self.target_deadline = None;
            self.pending_delivery = None;
        }
    }

    /// Ends the operation when its insertion provider disappeared.
    pub fn fail_provider_lost(&mut self) {
        let message = "the insertion provider is no longer available".to_owned();
        let failure = if matches!(self.payload, PastePayload::Typed(_)) {
            PasteFailure::typing(None, message)
        } else {
            PasteFailure::new(None, message)
        };
        self.fail(failure);
    }

    /// Ends the operation after a privacy wipe and drops any held text.
    pub fn abandon(&mut self, reason: PasteAbandonReason) {
        if !self.is_terminal() {
            self.stage = PasteStage::Abandoned(reason);
            self.payload = PastePayload::Cleared;
            self.target_deadline = None;
            self.pending_delivery = None;
        }
    }

    /// Advances the wait with the observations and, once both holds are gone,
    /// delivers the paste synchronously.
    ///
    /// The clipboard worker uses [`Self::advance_handoff`] and
    /// [`Self::deliver_chord`] for chord pastes so the target lookup does not
    /// block it; this method remains the typed path and the state-machine test
    /// seam.
    pub fn advance<B: ClipboardBackend, I: InsertionBackend + ?Sized>(
        &mut self,
        now: Instant,
        observation: PasteObservation,
        still_owned: bool,
        backend: &mut B,
        provider: &mut I,
    ) -> &PasteStage {
        let stage = self.advance_handoff(now, observation);
        if stage.is_ready() {
            self.send(still_owned, backend, provider);
        }
        &self.stage
    }

    /// Advances only the focus and modifier handoff, without delivering.
    ///
    /// The caller hides its window once the stage reaches
    /// [`PasteStage::WaitingForFocus`]. A ready handoff leaves the public stage at
    /// `WaitingForFocus` while a chord target lookup is pending.
    pub fn advance_handoff(&mut self, now: Instant, observation: PasteObservation) -> HandoffStage {
        if self.stage.is_terminal() {
            return self.handoff.stage();
        }
        if self.pending_delivery.is_some() && !observation.focus_released {
            // The focus came back while the chosen keys waited; the next target
            // may be a different application, so look it up again.
            self.pending_delivery = None;
        }
        if matches!(self.stage, PasteStage::Staged | PasteStage::Prepared) {
            self.stage = PasteStage::WaitingForModifiers;
        }
        let mut stage = self.handoff.advance(now, observation);
        if stage == HandoffStage::WaitingForFocus {
            self.stage = PasteStage::WaitingForFocus;
            // The observation may already report a released focus, so take it
            // in the same tick.
            stage = self.handoff.advance(now, observation);
        } else if stage == HandoffStage::WaitingForModifiers {
            self.stage = PasteStage::WaitingForModifiers;
        }
        if let HandoffStage::Abandoned(reason) = stage {
            self.stage = PasteStage::Abandoned(match reason {
                HandoffAbandonReason::FocusTimeout => PasteAbandonReason::FocusTimeout,
                HandoffAbandonReason::ModifiersHeld => PasteAbandonReason::ModifiersHeld,
            });
            self.payload = PastePayload::Cleared;
            self.target_deadline = None;
            self.pending_delivery = None;
        }
        stage
    }

    /// Sends a chord after the target lookup replied or its deadline passed.
    ///
    /// Everything is re-checked against the state at this moment: the paste must
    /// still be pending, focus still elsewhere, modifiers released, and Kestrel
    /// must still own the staged selection. If the focus came back while the
    /// lookup was pending, the chosen keys are discarded, because the focus may
    /// land in a different application next; the next ready handoff starts a new
    /// lookup. A held modifier alone keeps the chosen keys and waits for release.
    pub fn deliver_chord<B: ClipboardBackend, I: InsertionBackend + ?Sized>(
        &mut self,
        now: Instant,
        keys: ClipboardPasteKeys,
        observation: PasteObservation,
        still_owned: bool,
        backend: &mut B,
        provider: &mut I,
    ) -> &PasteStage {
        if self.stage.is_terminal() || !self.is_chord() {
            self.target_deadline = None;
            self.pending_delivery = None;
            return &self.stage;
        }
        let keys = self.chord_keys(keys);
        self.target_deadline = None;
        if !observation.focus_released {
            // The focus can return to a different application, so this lookup's
            // keys no longer describe the next target.
            self.pending_delivery = None;
            let stage = self.handoff.rearm(now, observation);
            self.stage = match stage {
                HandoffStage::WaitingForModifiers => PasteStage::WaitingForModifiers,
                HandoffStage::WaitingForFocus => PasteStage::WaitingForFocus,
                HandoffStage::Ready | HandoffStage::Abandoned(_) => self.stage.clone(),
            };
            return &self.stage;
        }
        if !observation.modifiers_released {
            // The focus stayed elsewhere; the target application is unchanged.
            self.pending_delivery = Some(keys);
            let stage = self.handoff.rearm(now, observation);
            self.stage = match stage {
                HandoffStage::WaitingForModifiers => PasteStage::WaitingForModifiers,
                HandoffStage::WaitingForFocus => PasteStage::WaitingForFocus,
                HandoffStage::Ready | HandoffStage::Abandoned(_) => self.stage.clone(),
            };
            return &self.stage;
        }
        self.pending_delivery = None;
        self.settings.keys = keys;
        self.send(still_owned, backend, provider);
        &self.stage
    }

    /// A chord is never `type_text`; a stale policy choice falls back to the
    /// chord captured when the paste started.
    fn chord_keys(&self, keys: ClipboardPasteKeys) -> ClipboardPasteKeys {
        debug_assert_ne!(
            keys,
            ClipboardPasteKeys::TypeText,
            "a chord paste cannot send type_text"
        );
        if keys == ClipboardPasteKeys::TypeText {
            self.default_keys
        } else {
            keys
        }
    }

    /// Takes the chosen keys once a re-armed handoff is ready again.
    pub fn take_pending_delivery(&mut self) -> Option<ClipboardPasteKeys> {
        if self.stage.is_terminal() || self.awaiting_target() || !self.handoff.stage().is_ready() {
            return None;
        }
        self.pending_delivery.take()
    }

    fn send<B: ClipboardBackend, I: InsertionBackend + ?Sized>(
        &mut self,
        still_owned: bool,
        backend: &mut B,
        provider: &mut I,
    ) {
        if self.stage.is_terminal() {
            return;
        }
        match std::mem::replace(&mut self.payload, PastePayload::Cleared) {
            PastePayload::Staged(staged) => {
                self.send_chord(&staged, still_owned, backend, provider);
            }
            PastePayload::Typed(text) => {
                self.stage = PasteStage::Sending;
                log::debug!(
                    target: "clipboard.history",
                    "typing the paste text through {}",
                    provider.provider().label()
                );
                self.stage = match provider.insert_text(text.expose()) {
                    Ok(()) => PasteStage::Typed,
                    Err(error) => PasteStage::Failed(PasteFailure::typing(
                        Some(provider.provider()),
                        error.message,
                    )),
                };
            }
            PastePayload::Cleared => {
                self.stage = PasteStage::Abandoned(PasteAbandonReason::Wiped);
            }
        }
    }

    fn send_chord<B: ClipboardBackend, I: InsertionBackend + ?Sized>(
        &mut self,
        staged: &OwnedSelection,
        still_owned: bool,
        backend: &mut B,
        provider: &mut I,
    ) {
        if !still_owned {
            self.stage = PasteStage::Abandoned(PasteAbandonReason::ClipboardChanged);
            return;
        }
        // The cached ownership predates this tick, and a takeover may offer the
        // same bytes, so the backend confirms the live selection first.
        match backend.owns_selection(staged) {
            Ok(true) => {}
            Ok(false) => {
                self.stage = PasteStage::Abandoned(PasteAbandonReason::ClipboardChanged);
                return;
            }
            Err(error) => {
                self.stage = PasteStage::Abandoned(read_abandon_reason(&error));
                return;
            }
        }
        let keys = self.chord_keys(self.settings.keys);
        match holds_staged(backend, staged, &self.settings) {
            Ok(true) => {
                if let Some(watch) = self.restore_watch.as_ref() {
                    // Kestrel's own confirmation read is complete; only reads
                    // from now on come from the paste target.
                    self.restore_baseline = Some(watch.reads());
                }
                self.stage = PasteStage::Sending;
                self.stage = match provider.press_keys(keys) {
                    Ok(()) => PasteStage::Done(keys),
                    Err(error) => PasteStage::Failed(PasteFailure::new(
                        Some(provider.provider()),
                        error.message,
                    )),
                };
            }
            Ok(false) => {
                self.stage = PasteStage::Abandoned(PasteAbandonReason::ClipboardChanged);
            }
            Err(error) => {
                self.stage = PasteStage::Abandoned(read_abandon_reason(&error));
            }
        }
    }
}

fn read_abandon_reason(error: &ClipboardError) -> PasteAbandonReason {
    match error.kind {
        ClipboardErrorKind::Unavailable => PasteAbandonReason::ClipboardReadUnsupported,
        _ => PasteAbandonReason::ClipboardUnreadable,
    }
}

/// Reads the live selection back, bounded, and compares it with the staged one.
fn holds_staged<B: ClipboardBackend>(
    backend: &mut B,
    staged: &OwnedSelection,
    settings: &PasteSettings,
) -> Result<bool, ClipboardError> {
    match staged {
        OwnedSelection::Text(text) => Ok(backend.read_text()?.as_deref() == Some(text.as_str())),
        OwnedSelection::ImagePng(bytes) => {
            Ok(backend.read_image_png(settings.max_image_bytes)?.as_deref()
                == Some(bytes.as_slice()))
        }
        OwnedSelection::Files(paths) => Ok(backend
            .read_file_list(settings.max_file_entries)?
            .as_deref()
            == Some(paths.as_slice())),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use kestrel_core::ClipboardPasteKeys;
    use kestrel_platform::clipboard::{
        ClipboardBackend, ClipboardEntryKind, ClipboardError, ClipboardErrorKind,
        ClipboardKindSupport, ClipboardProvider, OwnedSelection,
    };
    use kestrel_platform::snippets::{
        InsertionBackend, InsertionError, InsertionErrorKind, InsertionProvider,
    };

    use crate::clipboard::Unlogged;

    use super::{PasteAbandonReason, PasteObservation, PasteOperation, PasteSettings, PasteStage};

    /// The owner of everything this fake writes.
    const SELF_OWNER: u32 = 1;
    /// An application that took the selection after Kestrel wrote it.
    const FOREIGN_OWNER: u32 = 2;

    #[derive(Default)]
    struct FakeBackend {
        text: Option<String>,
        read_error: Option<ClipboardErrorKind>,
        /// The current owner of the selection.
        owner: u32,
        /// Formats the current selection offers.
        offered_types: Vec<String>,
    }

    impl ClipboardBackend for FakeBackend {
        fn provider(&self) -> ClipboardProvider {
            ClipboardProvider::WaylandDataControl
        }

        fn kind_support(&self) -> ClipboardKindSupport {
            ClipboardKindSupport::TEXT_ONLY
        }

        fn read_text(&mut self) -> Result<Option<String>, ClipboardError> {
            if let Some(kind) = self.read_error {
                return Err(ClipboardError {
                    kind,
                    message: "the fake backend cannot read".to_owned(),
                });
            }
            Ok(self.text.clone())
        }

        fn write_text(&mut self, text: &str) -> Result<(), ClipboardError> {
            self.text = Some(text.to_owned());
            Ok(())
        }

        fn offered_kind(&mut self) -> Result<Option<ClipboardEntryKind>, ClipboardError> {
            Ok(self.text.as_ref().map(|_| ClipboardEntryKind::Text))
        }

        fn clear_if_matches(&mut self, expected: &OwnedSelection) -> Result<bool, ClipboardError> {
            let matches = matches!((expected, self.text.as_deref()), (OwnedSelection::Text(text), Some(current)) if text == current);
            if matches {
                self.text = None;
            }
            Ok(matches)
        }

        fn owns_selection(&mut self, expected: &OwnedSelection) -> Result<bool, ClipboardError> {
            let matches = matches!((expected, self.text.as_deref()), (OwnedSelection::Text(text), Some(current)) if text == current);
            Ok(self.owner == SELF_OWNER && matches)
        }

        fn offered_types(&mut self) -> Result<Option<Vec<String>>, ClipboardError> {
            Ok(Some(self.offered_types.clone()))
        }
    }

    #[derive(Default)]
    struct FakeProvider {
        keys: Vec<ClipboardPasteKeys>,
        texts: Vec<String>,
        error: Option<InsertionError>,
    }

    impl InsertionBackend for FakeProvider {
        fn provider(&self) -> InsertionProvider {
            InsertionProvider::Wtype
        }

        fn insert_text(&mut self, text: &str) -> Result<(), InsertionError> {
            self.texts.push(text.to_owned());
            Ok(())
        }

        fn press_keys(&mut self, keys: ClipboardPasteKeys) -> Result<(), InsertionError> {
            if let Some(error) = &self.error {
                return Err(error.clone());
            }
            self.keys.push(keys);
            Ok(())
        }
    }

    fn settings(keys: ClipboardPasteKeys) -> PasteSettings {
        PasteSettings {
            keys,
            paste_key_overrides: Vec::new(),
            focus_timeout: Duration::from_secs(1),
            modifier_timeout: Duration::from_millis(500),
            max_image_bytes: 1024,
            max_file_entries: 4,
            type_text_max_bytes: 64,
        }
    }

    fn staged_text(text: &str, now: Instant) -> (PasteOperation, FakeBackend, FakeProvider) {
        let operation = PasteOperation::staged(
            7,
            OwnedSelection::Text(text.to_owned()),
            settings(ClipboardPasteKeys::CtrlShiftV),
            now,
        );
        (
            operation,
            FakeBackend {
                text: Some(text.to_owned()),
                read_error: None,
                owner: SELF_OWNER,
                offered_types: vec!["text/plain;charset=utf-8".to_owned()],
            },
            FakeProvider::default(),
        )
    }

    fn released() -> PasteObservation {
        PasteObservation {
            focus_released: true,
            modifiers_released: true,
        }
    }

    #[test]
    fn a_waiting_paste_sends_its_chord_once_after_both_holds_clear() {
        let now = Instant::now();
        let (mut operation, mut backend, mut provider) = staged_text("one", now);

        // The focus can leave first; the chord still waits for the modifiers.
        assert_eq!(
            operation.advance(
                now,
                PasteObservation {
                    focus_released: true,
                    modifiers_released: false,
                },
                true,
                &mut backend,
                &mut provider
            ),
            &PasteStage::WaitingForModifiers
        );
        assert!(
            provider.keys.is_empty(),
            "nothing is sent while a modifier remains"
        );

        // The release is observed while the window still holds the focus.
        assert_eq!(
            operation.advance(
                now + Duration::from_millis(10),
                PasteObservation {
                    focus_released: false,
                    modifiers_released: true,
                },
                true,
                &mut backend,
                &mut provider,
            ),
            &PasteStage::WaitingForFocus
        );
        assert!(
            provider.keys.is_empty(),
            "nothing is sent while the window holds the focus"
        );

        let sent_at = now + Duration::from_millis(20);
        assert_eq!(
            operation.advance(sent_at, released(), true, &mut backend, &mut provider),
            &PasteStage::Done(ClipboardPasteKeys::CtrlShiftV)
        );
        assert_eq!(provider.keys, [ClipboardPasteKeys::CtrlShiftV]);

        // A finished paste never sends again.
        operation.advance(
            sent_at + Duration::from_secs(1),
            released(),
            true,
            &mut backend,
            &mut provider,
        );
        assert_eq!(
            operation.stage(),
            &PasteStage::Done(ClipboardPasteKeys::CtrlShiftV)
        );
        assert_eq!(
            operation.stage().message().as_deref(),
            Some("Pasted into the previous application with Ctrl+Shift+V")
        );
        assert_eq!(provider.keys.len(), 1);
    }

    #[test]
    fn paste_keys_choose_a_rule_then_a_terminal_then_the_default() {
        use kestrel_core::{ClipboardPasteKeys, PasteKeyOverride};

        use super::{TERMINAL_APP_IDS, paste_keys_for_app};

        let rule = PasteKeyOverride {
            app_id: "org.example.Editor".to_owned(),
            keys: ClipboardPasteKeys::ShiftInsert,
        };
        let rules = [rule];
        assert_eq!(
            paste_keys_for_app(
                Some("ORG.EXAMPLE.EDITOR"),
                &rules,
                ClipboardPasteKeys::CtrlV
            ),
            ClipboardPasteKeys::ShiftInsert,
            "a rule matches its app case-insensitively"
        );
        assert_eq!(
            paste_keys_for_app(
                Some("  org.example.Editor  "),
                &rules,
                ClipboardPasteKeys::CtrlV
            ),
            ClipboardPasteKeys::ShiftInsert,
            "the app ID is trimmed before matching"
        );
        for terminal in ["kitty", "Alacritty", "gnome-terminal-server", "XTerm"] {
            assert_eq!(
                paste_keys_for_app(Some(terminal), &rules, ClipboardPasteKeys::CtrlV),
                ClipboardPasteKeys::CtrlShiftV,
                "{terminal}"
            );
        }
        assert_eq!(
            paste_keys_for_app(
                Some("org.example.Editor"),
                &[],
                ClipboardPasteKeys::ShiftInsert
            ),
            ClipboardPasteKeys::ShiftInsert,
            "a rule wins over the default, and a terminal without a rule beats it too"
        );
        assert_eq!(
            paste_keys_for_app(
                Some("org.example.Unknown"),
                &rules,
                ClipboardPasteKeys::ShiftInsert
            ),
            ClipboardPasteKeys::ShiftInsert,
            "an unknown application keeps the default"
        );
        assert_eq!(
            paste_keys_for_app(
                Some("org.example.Unknown"),
                &rules,
                ClipboardPasteKeys::TypeText
            ),
            ClipboardPasteKeys::TypeText,
            "the typed method stays the default where nothing matches"
        );
        for missing in [None, Some(""), Some("   ")] {
            assert_eq!(
                paste_keys_for_app(missing, &rules, ClipboardPasteKeys::CtrlV),
                ClipboardPasteKeys::CtrlV
            );
        }
        assert!(
            TERMINAL_APP_IDS
                .iter()
                .all(|terminal| !terminal.trim().is_empty()),
            "every built-in terminal has an ID"
        );
    }

    #[test]
    fn chosen_keys_replace_the_staged_chord_before_delivery() {
        let now = Instant::now();
        let (mut operation, mut backend, mut provider) = staged_text("one", now);
        assert_eq!(
            operation.advance_handoff(
                now + Duration::from_millis(10),
                PasteObservation {
                    focus_released: false,
                    modifiers_released: true,
                },
            ),
            super::HandoffStage::WaitingForFocus
        );
        assert!(
            !operation.awaiting_target(),
            "no lookup starts before the focus leaves"
        );
        let deadline = now + Duration::from_millis(500);
        assert!(operation.begin_target_lookup(deadline, 1));
        assert!(operation.awaiting_target());
        assert!(
            operation
                .advance_handoff(now + Duration::from_millis(20), released())
                .is_ready()
        );
        assert_eq!(
            operation.deliver_chord(
                now + Duration::from_millis(20),
                ClipboardPasteKeys::ShiftInsert,
                released(),
                true,
                &mut backend,
                &mut provider
            ),
            &PasteStage::Done(ClipboardPasteKeys::ShiftInsert)
        );
        assert_eq!(provider.keys, [ClipboardPasteKeys::ShiftInsert]);
        assert!(!operation.awaiting_target(), "the deadline is cleared");
    }

    #[test]
    fn a_clipboard_change_aborts_without_a_keystroke() {
        let now = Instant::now();
        let (mut operation, mut backend, mut provider) = staged_text("one", now);
        backend.text = Some("two".to_owned());

        let stage = operation.advance(now, released(), true, &mut backend, &mut provider);
        assert_eq!(
            stage,
            &PasteStage::Abandoned(PasteAbandonReason::ClipboardChanged)
        );
        assert!(
            provider.keys.is_empty(),
            "a changed clipboard sends nothing"
        );

        // Another application owns the selection now: the plain text still
        // matches while the owner and the offered formats differ.
        let (mut operation, mut backend, mut provider) = staged_text("one", now);
        backend.owner = FOREIGN_OWNER;
        backend.offered_types = vec!["text/html".to_owned(), "text/plain".to_owned()];

        let stage = operation.advance(now, released(), true, &mut backend, &mut provider);
        assert_eq!(
            stage,
            &PasteStage::Abandoned(PasteAbandonReason::ClipboardChanged)
        );
        assert!(
            provider.keys.is_empty(),
            "a takeover with identical text sends nothing"
        );
    }

    #[test]
    fn a_released_ownership_aborts_without_reading_the_clipboard() {
        let now = Instant::now();
        let (mut operation, mut backend, mut provider) = staged_text("one", now);
        backend.read_error = Some(ClipboardErrorKind::ReadFailed);

        let stage = operation.advance(now, released(), false, &mut backend, &mut provider);
        assert_eq!(
            stage,
            &PasteStage::Abandoned(PasteAbandonReason::ClipboardChanged)
        );
        assert!(provider.keys.is_empty());
    }

    #[test]
    fn modifier_timeout_and_focus_timeout_abandon_the_operation() {
        let now = Instant::now();
        let (mut operation, mut backend, mut provider) = staged_text("one", now);
        let modifiers_late = now + Duration::from_secs(2);

        // A held modifier is a modifier timeout, whatever the focus did.
        assert_eq!(
            operation.advance(
                modifiers_late,
                PasteObservation {
                    focus_released: true,
                    modifiers_released: false,
                },
                true,
                &mut backend,
                &mut provider
            ),
            &PasteStage::Abandoned(PasteAbandonReason::ModifiersHeld)
        );
        assert!(provider.keys.is_empty());

        let (mut operation, mut backend, mut provider) = staged_text("one", now);
        let modifiers_clear = now + Duration::from_millis(10);
        assert_eq!(
            operation.advance(
                modifiers_clear,
                PasteObservation {
                    focus_released: false,
                    modifiers_released: true,
                },
                true,
                &mut backend,
                &mut provider,
            ),
            &PasteStage::WaitingForFocus
        );
        // The window keeps the focus for the whole focus bound.
        assert_eq!(
            operation.advance(
                modifiers_clear + Duration::from_secs(1),
                PasteObservation {
                    focus_released: false,
                    modifiers_released: true,
                },
                true,
                &mut backend,
                &mut provider,
            ),
            &PasteStage::Abandoned(PasteAbandonReason::FocusTimeout)
        );
        assert!(provider.keys.is_empty());
    }

    #[test]
    fn an_unreadable_clipboard_reports_the_capability_and_sends_nothing() {
        for (kind, expected) in [
            (
                ClipboardErrorKind::Unavailable,
                PasteAbandonReason::ClipboardReadUnsupported,
            ),
            (
                ClipboardErrorKind::ReadFailed,
                PasteAbandonReason::ClipboardUnreadable,
            ),
        ] {
            let now = Instant::now();
            let (mut operation, mut backend, mut provider) = staged_text("one", now);
            backend.read_error = Some(kind);
            assert_eq!(
                operation.advance(now, released(), true, &mut backend, &mut provider),
                &PasteStage::Abandoned(expected),
                "{kind:?}"
            );
            assert!(provider.keys.is_empty());
        }
    }

    #[test]
    fn a_provider_failure_is_reported_and_a_second_paste_starts_cleanly() {
        let now = Instant::now();
        let (mut operation, mut backend, mut provider) = staged_text("one", now);
        provider.error = Some(InsertionError {
            kind: InsertionErrorKind::Rejected,
            message: "wtype refused the paste".to_owned(),
        });

        let stage = operation.advance(now, released(), true, &mut backend, &mut provider);
        let PasteStage::Failed(failure) = stage else {
            panic!("expected a provider failure, got {stage:?}");
        };
        assert_eq!(failure.provider, Some(InsertionProvider::Wtype));
        assert!(failure.message().contains("wtype refused the paste"));
        assert!(provider.keys.is_empty());

        // The terminal operation no longer blocks a new one.
        let mut next = PasteOperation::staged(
            8,
            OwnedSelection::Text("one".to_owned()),
            settings(ClipboardPasteKeys::CtrlV),
            now,
        );
        provider.error = None;
        assert_eq!(
            next.advance(now, released(), true, &mut backend, &mut provider),
            &PasteStage::Done(ClipboardPasteKeys::CtrlV)
        );
        assert_eq!(provider.keys, [ClipboardPasteKeys::CtrlV]);
    }

    fn typed_text(text: &str, now: Instant) -> (PasteOperation, FakeBackend, FakeProvider) {
        (
            PasteOperation::typed(
                7,
                Unlogged::new(text.to_owned()),
                settings(ClipboardPasteKeys::TypeText),
                now,
            ),
            FakeBackend::default(),
            FakeProvider::default(),
        )
    }

    #[test]
    fn a_typed_paste_types_once_after_both_holds_clear() {
        let now = Instant::now();
        let (mut operation, mut backend, mut provider) = typed_text("one", now);
        assert_eq!(operation.stage(), &PasteStage::Prepared);

        assert_eq!(
            operation.advance(
                now,
                PasteObservation {
                    focus_released: true,
                    modifiers_released: false,
                },
                true,
                &mut backend,
                &mut provider
            ),
            &PasteStage::WaitingForModifiers
        );
        assert!(
            provider.texts.is_empty(),
            "nothing is typed while a modifier remains"
        );

        assert_eq!(
            operation.advance(
                now + Duration::from_millis(10),
                PasteObservation {
                    focus_released: false,
                    modifiers_released: true,
                },
                true,
                &mut backend,
                &mut provider,
            ),
            &PasteStage::WaitingForFocus
        );
        assert!(
            provider.texts.is_empty(),
            "nothing is typed while the window holds the focus"
        );

        let typed_at = now + Duration::from_millis(20);
        assert_eq!(
            operation.advance(typed_at, released(), true, &mut backend, &mut provider),
            &PasteStage::Typed
        );
        assert_eq!(provider.texts, ["one"]);
        assert!(provider.keys.is_empty(), "a typed paste sends no chord");

        operation.advance(
            typed_at + Duration::from_secs(1),
            released(),
            true,
            &mut backend,
            &mut provider,
        );
        assert_eq!(operation.stage(), &PasteStage::Typed);
        assert_eq!(provider.texts.len(), 1, "the text is typed once");
    }

    #[test]
    fn a_typed_paste_ignores_clipboard_ownership_and_a_wipe_stops_it() {
        let now = Instant::now();
        let (mut operation, mut backend, mut provider) = typed_text("one", now);
        backend.read_error = Some(ClipboardErrorKind::ReadFailed);
        backend.owner = FOREIGN_OWNER;

        assert_eq!(
            operation.advance(now, released(), false, &mut backend, &mut provider),
            &PasteStage::Typed,
            "nothing was staged, so the clipboard checks do not apply"
        );
        assert_eq!(provider.texts, ["one"]);

        let (mut operation, mut backend, mut provider) = typed_text("two", now);
        operation.abandon(PasteAbandonReason::Wiped);
        assert_eq!(
            operation.advance(now, released(), true, &mut backend, &mut provider),
            &PasteStage::Abandoned(PasteAbandonReason::Wiped)
        );
        assert!(provider.texts.is_empty(), "a wiped paste types nothing");
        assert!(provider.keys.is_empty());
    }
}
