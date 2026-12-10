//! The paste and snippet-insert handoff: hiding every Kestrel surface, waiting
//! for focus and modifiers to clear, then reporting the outcome.

use std::{
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use adw::glib;
use adw::prelude::*;

use super::{
    ApplicationController, ControllerOperation, SnippetsOperation, TargetedPanel,
    apply_targeted_panel,
};

/// How long every Kestrel surface must stay hidden before delivery, so the
/// compositor has moved keyboard focus to the previous application.
const HANDOFF_SETTLE: Duration = Duration::from_millis(150);

/// Reports focus released only after every surface has stayed hidden for the
/// settle period.
struct HiddenSettle {
    settle: Duration,
    hidden_since: Option<Instant>,
}

impl HiddenSettle {
    fn new(settle: Duration) -> Self {
        Self {
            settle,
            hidden_since: None,
        }
    }

    fn observe(&mut self, all_hidden: bool, now: Instant) -> bool {
        if !all_hidden {
            self.hidden_since = None;
            return false;
        }
        let since = *self.hidden_since.get_or_insert(now);
        now.saturating_duration_since(since) >= self.settle
    }
}

/// Focus and held modifiers, observed on the GTK thread while a paste waits.
fn paste_observation(
    application: &gtk::Application,
    settle: &mut HiddenSettle,
) -> kestrel_services::paste::PasteObservation {
    // A layer surface can keep keyboard input while GTK reports it inactive, so
    // hiding is the precondition; the settle covers the compositor's focus move.
    let all_hidden = application
        .windows()
        .iter()
        .all(|window| !window.is_visible());
    let focus_released = settle.observe(all_hidden, Instant::now());
    let held = gtk::gdk::Display::default()
        .and_then(|display| display.default_seat())
        .and_then(|seat| seat.keyboard())
        .map(|keyboard| keyboard.modifier_state());
    let held_modifiers = gtk::gdk::ModifierType::CONTROL_MASK
        | gtk::gdk::ModifierType::SHIFT_MASK
        | gtk::gdk::ModifierType::ALT_MASK
        | gtk::gdk::ModifierType::SUPER_MASK
        | gtk::gdk::ModifierType::HYPER_MASK
        | gtk::gdk::ModifierType::META_MASK;
    kestrel_services::paste::PasteObservation {
        focus_released,
        modifiers_released: held.is_none_or(|state| !state.intersects(held_modifiers)),
    }
}

/// The two text-entry handoffs that hide Kestrel before typing elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HandoffKind {
    ClipboardPaste,
    SnippetInsert,
}

impl ApplicationController {
    /// Waits for held modifiers to clear while the window keeps the focus, hides
    /// every Kestrel window, then reports the focus until the operation ends.
    pub(super) fn begin_handoff_observation(&self, kind: HandoffKind) {
        use kestrel_services::{paste::PasteStage, snippets::SnippetInsertionStage};

        let Some(application) = gtk::gio::Application::default()
            .and_then(|application| application.downcast::<gtk::Application>().ok())
        else {
            self.end_handoff(kind);
            return;
        };
        let Some(controller) = self.self_ref.borrow().upgrade() else {
            self.end_handoff(kind);
            return;
        };
        let state = Arc::clone(&self.state);
        let mut hidden = false;
        let mut sent = false;
        let mut settle = HiddenSettle::new(HANDOFF_SETTLE);
        glib::timeout_add_local(Duration::from_millis(40), move || {
            let observation = paste_observation(&application, &mut settle);
            let tick = {
                let mut guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                match kind {
                    HandoffKind::ClipboardPaste => {
                        guard.runtime.observe_clipboard_paste(observation);
                        guard.runtime.clipboard_snapshot().paste.map(|stage| {
                            (
                                matches!(
                                    stage,
                                    PasteStage::WaitingForFocus
                                        | PasteStage::Sending
                                        | PasteStage::Done(_)
                                        | PasteStage::Typed
                                ),
                                false,
                                stage.is_terminal(),
                                matches!(stage, PasteStage::Done(_) | PasteStage::Typed),
                                stage.message(),
                            )
                        })
                    }
                    HandoffKind::SnippetInsert => guard
                        .runtime
                        .observe_snippet_insert(observation)
                        .map(|stage| {
                            (
                                matches!(
                                    stage,
                                    SnippetInsertionStage::WaitingForFocus
                                        | SnippetInsertionStage::Ready
                                        | SnippetInsertionStage::Sending
                                        | SnippetInsertionStage::Done
                                ),
                                stage.is_ready(),
                                stage.is_terminal(),
                                matches!(stage, SnippetInsertionStage::Done),
                                stage.message(),
                            )
                        }),
                }
            };
            let Some((hides, ready, terminal, done, message)) = tick else {
                controller.end_handoff(kind);
                if kind == HandoffKind::ClipboardPaste {
                    // Nothing was staged, so no observation can finish the paste.
                    if let Some(application) = gtk::gio::Application::default()
                        .and_then(|application| application.downcast::<adw::Application>().ok())
                    {
                        controller.present(&application);
                    }
                    controller
                        .show_message("The paste did not start; the entry stays on the clipboard.");
                }
                return glib::ControlFlow::Break;
            };
            if hides && !hidden {
                hidden = true;
                // The floating surfaces are destroyed; the main window is hidden
                // so the compositor returns focus to the previous application.
                let surface = controller.floating.borrow_mut().take();
                if let Some(surface) = surface {
                    surface.window.close();
                }
                for window in application.windows() {
                    window.set_visible(false);
                }
            }
            if ready && !sent && !controller.refreshing.get() {
                sent = true;
                controller.request_operation(
                    ControllerOperation::Snippets(SnippetsOperation::InsertSend),
                    "kestrel-snippet-insert",
                );
            }
            if !terminal {
                return glib::ControlFlow::Continue;
            }
            controller.finish_handoff(kind, done, message);
            glib::ControlFlow::Break
        });
    }

    fn end_handoff(&self, kind: HandoffKind) {
        if kind == HandoffKind::SnippetInsert {
            self.snippet_insert_observing.set(false);
        }
    }

    /// Reports the outcome; a failed or abandoned operation brings the window back.
    fn finish_handoff(self: &Rc<Self>, kind: HandoffKind, done: bool, message: Option<String>) {
        self.end_handoff(kind);
        if !done {
            if let Some(application) = gtk::gio::Application::default()
                .and_then(|application| application.downcast::<adw::Application>().ok())
            {
                self.present(&application);
            }
            if let Some(message) = message {
                self.show_message(&message);
            }
        }
        let view_model = self.current_view_model();
        if kind == HandoffKind::ClipboardPaste {
            let last = view_model.clipboard.last_pasted_into.clone();
            if *self.shown_last_paste_app.borrow() != last {
                *self.shown_last_paste_app.borrow_mut() = last;
                self.apply_refresh_result(Ok((view_model, String::new())), TargetedPanel::Full);
                return;
            }
        }
        if let Some(view) = self.window.borrow().as_ref() {
            let panel = match kind {
                HandoffKind::ClipboardPaste => TargetedPanel::Clipboard,
                HandoffKind::SnippetInsert => TargetedPanel::Snippets,
            };
            apply_targeted_panel(view, &view_model, panel);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::HiddenSettle;

    #[test]
    fn handing_focus_over_waits_for_the_settle_after_every_surface_hides() {
        let start = Instant::now();
        let settle = Duration::from_millis(150);

        let mut hidden = HiddenSettle::new(settle);
        assert!(
            !hidden.observe(true, start),
            "hiding alone does not move the compositor's focus"
        );
        assert!(!hidden.observe(true, start + Duration::from_millis(149)));
        assert!(hidden.observe(true, start + Duration::from_millis(150)));

        let mut hidden = HiddenSettle::new(settle);
        assert!(!hidden.observe(false, start));
        assert!(!hidden.observe(true, start + Duration::from_millis(10)));
        assert!(
            !hidden.observe(false, start + Duration::from_millis(60)),
            "a surface reappearing restarts the settle"
        );
        assert!(!hidden.observe(true, start + Duration::from_millis(70)));
        assert!(!hidden.observe(true, start + Duration::from_millis(219)));
        assert!(hidden.observe(true, start + Duration::from_millis(220)));
    }
}
