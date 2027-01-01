//! Window switcher: the floating switcher surface, selection, and commit.
//!
//! Opening reuses an open switcher surface and refreshes its entries; turning
//! the feature off, Escape, or losing focus closes it without switching.

use std::{rc::Rc, thread};

use adw::{glib, prelude::*};
use async_channel::Receiver;
use kestrel::command_line::CommandLineAction;
use kestrel::{
    ApplicationViewModel, FocusTarget, SwitcherMode, TraySwitcher, WindowSwitcherCommand,
    WindowSwitcherCommitOutcome, WindowSwitcherOpen, WindowSwitcherRefresh,
    WindowSwitcherRefreshApplied, WindowSwitcherRefreshOutcome,
};

use super::{ApplicationController, present_with};
use crate::window::FloatingSurface;

impl ApplicationController {
    /// Opens the floating switcher without raising the main window in `mode`,
    /// or the configured default when `None`, and refreshes it when it is
    /// already open.
    pub(crate) fn open_window_switcher(
        self: &Rc<Self>,
        application: &adw::Application,
        mode: Option<SwitcherMode>,
    ) {
        let startup_id = self.activation_token.take();
        let action = if mode == Some(SwitcherMode::AllWindows) {
            CommandLineAction::OpenWindowSwitcherAll
        } else {
            CommandLineAction::OpenWindowSwitcher
        };
        let mut gate = self.command_gate(action).map(|gate| gate.to_string());
        let mut pending_refresh = None;
        let model = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if gate.is_none() {
                match state.runtime.open_window_switcher_from_cache(mode) {
                    Ok(WindowSwitcherOpen::Cached(refresh)) => {
                        pending_refresh = Some(refresh);
                    }
                    Ok(WindowSwitcherOpen::Uncached) => {
                        if let Err(reason) = state.runtime.open_window_switcher_in(mode) {
                            gate = Some(reason);
                        }
                    }
                    Err(reason) => gate = Some(reason),
                }
            } else {
                state.runtime.cancel_window_switcher();
            }
            state.runtime.window_switcher_view_model()
        };

        let existing = self
            .floating
            .borrow()
            .as_ref()
            .filter(|surface| {
                surface.kind == FocusTarget::WindowSwitcher && surface.is_gated() == gate.is_some()
            })
            .map(|surface| surface.window.clone());
        if let Some(window) = existing {
            if let Some(surface) = self.floating.borrow().as_ref() {
                surface.set_window_switcher(&model, gate.as_deref());
            }
            present_with(&window, startup_id.as_deref());
        } else {
            if self.floating.borrow().is_some() {
                self.close_floating();
            }

            let parent = self
                .window
                .borrow()
                .as_ref()
                .map(|view| view.window.clone().upcast::<gtk::Window>());
            let surface = FloatingSurface::window_switcher(
                application,
                parent.as_ref(),
                startup_id.as_deref(),
                &self.commands,
                &model,
                gate.as_deref(),
            );
            let weak_controller = Rc::downgrade(self);
            surface.window.connect_close_request(move |closing| {
                let Some(controller) = weak_controller.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let owned = controller
                    .floating
                    .borrow()
                    .as_ref()
                    .is_some_and(|surface| &surface.window == closing);
                if owned {
                    controller.floating.borrow_mut().take();
                    controller
                        .state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .runtime
                        .cancel_window_switcher();
                }
                glib::Propagation::Proceed
            });
            self.floating.replace(Some(surface));
        }
        if let Some(refresh) = pending_refresh {
            start_window_switcher_refresh(self, refresh);
        }
    }

    fn close_window_switcher_surface(&self) {
        let window = self
            .floating
            .borrow()
            .as_ref()
            .filter(|surface| surface.kind == FocusTarget::WindowSwitcher)
            .map(|surface| surface.window.clone());
        let Some(window) = window else {
            return;
        };
        self.floating.borrow_mut().take();
        window.close();
    }

    /// Pushes the window switcher tray items' availability, if the tray is open.
    pub(crate) fn publish_tray_switcher(&self, view_model: &ApplicationViewModel) {
        let Some(sink) = self.tray_switcher.borrow().clone() else {
            return;
        };
        sink.publish(TraySwitcher::from_view_model(view_model));
    }
}

/// Reads the window list on a worker thread; the controller state lock is not
/// held while the provider may block. Only the shared provider slot is locked.
fn start_window_switcher_refresh(
    controller: &Rc<ApplicationController>,
    refresh: WindowSwitcherRefresh,
) {
    let results = controller.window_switcher_results.clone();
    let spawned = thread::Builder::new()
        .name("kestrel-switcher-refresh".to_owned())
        .spawn(move || {
            let outcome = refresh.run();
            let _ = results.send_blocking(outcome);
        });
    if let Err(error) = spawned {
        log::warn!(target: "windows.switcher", "refresh worker could not start: {error}");
    }
}

/// Applies a finished refresh on the GTK main loop.
pub(crate) fn apply_refresh_result(
    controller: &Rc<ApplicationController>,
    outcome: WindowSwitcherRefreshOutcome,
) {
    let (applied, model) = {
        let mut state = controller
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let applied = state.runtime.apply_window_switcher_refresh(outcome);
        let model = (!matches!(applied, WindowSwitcherRefreshApplied::Stale))
            .then(|| state.runtime.window_switcher_view_model());
        (applied, model)
    };
    let Some(model) = model else {
        return;
    };
    let floating = controller.floating.borrow();
    let Some(surface) = floating
        .as_ref()
        .filter(|surface| surface.kind == FocusTarget::WindowSwitcher)
    else {
        return;
    };
    match applied {
        WindowSwitcherRefreshApplied::Failed(message) => {
            surface.set_window_switcher(&model, Some(&message));
        }
        WindowSwitcherRefreshApplied::Updated
        | WindowSwitcherRefreshApplied::FailedKeepingKnownList => {
            surface.set_window_switcher(&model, None);
        }
        WindowSwitcherRefreshApplied::Stale => {}
    }
}

/// Receives worker refresh results on the GTK main loop.
pub(crate) fn dispatch_refresh_results(
    controller: &Rc<ApplicationController>,
    receiver: Receiver<WindowSwitcherRefreshOutcome>,
) {
    let controller = Rc::downgrade(controller);
    glib::spawn_future_local(async move {
        while let Ok(outcome) = receiver.recv().await {
            let Some(controller) = controller.upgrade() else {
                break;
            };
            apply_refresh_result(&controller, outcome);
        }
    });
}

/// Handles one selection, commit, or cancel request from the surface.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: WindowSwitcherCommand) {
    match command {
        WindowSwitcherCommand::Move(direction) => {
            let model = {
                let mut state = controller
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let _ = state.runtime.move_window_switcher_selection(direction);
                state.runtime.window_switcher_view_model()
            };
            if let Some(surface) = controller
                .floating
                .borrow()
                .as_ref()
                .filter(|surface| surface.kind == FocusTarget::WindowSwitcher)
            {
                surface.set_window_switcher(&model, None);
            }
        }
        WindowSwitcherCommand::Commit { handle } => {
            let outcome = {
                let mut state = controller
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state.runtime.commit_window_switcher(handle)
            };
            match outcome {
                Ok(WindowSwitcherCommitOutcome::Activated) => {
                    controller.close_window_switcher_surface();
                }
                Ok(_) => {
                    let model = {
                        let state = controller
                            .state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        state.runtime.window_switcher_view_model()
                    };
                    if let Some(surface) = controller
                        .floating
                        .borrow()
                        .as_ref()
                        .filter(|surface| surface.kind == FocusTarget::WindowSwitcher)
                    {
                        surface.set_window_switcher(&model, None);
                    }
                }
                Err(message) => {
                    let model = {
                        let state = controller
                            .state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        state.runtime.window_switcher_view_model()
                    };
                    if let Some(surface) = controller
                        .floating
                        .borrow()
                        .as_ref()
                        .filter(|surface| surface.kind == FocusTarget::WindowSwitcher)
                    {
                        surface.set_window_switcher(&model, Some(&message));
                    }
                }
            }
        }
        WindowSwitcherCommand::Cancel => {
            controller
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .runtime
                .cancel_window_switcher();
            controller.close_window_switcher_surface();
        }
    }
}
