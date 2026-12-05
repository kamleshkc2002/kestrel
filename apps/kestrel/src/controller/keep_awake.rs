//! Keep awake: start, stop, and length choice, the tray submenu, and keeping
//! the keep-awake row from going back to an older state.

use std::rc::Rc;

use kestrel::{ApplicationViewModel, KeepAwakeCommand};

use crate::{ApplicationController, ControllerOperation, ControllerState, TargetedPanel};

/// Runs one keep-awake command from the window, tray, overlay, or command line.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: KeepAwakeCommand) {
    controller.request_operation(
        ControllerOperation::KeepAwake(command),
        "kestrel-keep-awake",
    );
}

impl ApplicationController {
    /// Pushes the keep-awake submenu to the tray, if it is open.
    pub(crate) fn publish_tray_keep_awake(&self, view_model: &ApplicationViewModel) {
        let Some(sink) = self.tray_keep_awake.borrow().clone() else {
            return;
        };
        sink.publish(kestrel::TrayKeepAwake::from_view_model(view_model));
    }

    /// Whether `stamp` is not older than the keep-awake state already shown.
    pub(crate) fn keep_awake_stamp_is_current(
        &self,
        stamp: Option<kestrel::KeepAwakeStamp>,
    ) -> bool {
        match (stamp, self.last_keep_awake_stamp.get()) {
            (Some(incoming), Some(applied)) => incoming >= applied,
            _ => true,
        }
    }

    /// Avoids regressing the keep-awake row when a full refresh predates a tick.
    pub(crate) fn settle_keep_awake(&self, view_model: &mut ApplicationViewModel) {
        let toggle = view_model
            .quick_toggles
            .iter()
            .find(|toggle| toggle.id == kestrel::QuickToggleId::KeepAwake);
        let Some(toggle) = toggle else {
            return;
        };
        if self.keep_awake_stamp_is_current(toggle.keep_awake_stamp) {
            self.last_keep_awake_stamp.set(toggle.keep_awake_stamp);
            *self.last_keep_awake.borrow_mut() = Some(toggle.clone());
            return;
        }
        let newer = self.last_keep_awake.borrow().clone();
        let Some(newer) = newer else {
            return;
        };
        if let Some(toggle) = view_model
            .quick_toggles
            .iter_mut()
            .find(|toggle| toggle.id == kestrel::QuickToggleId::KeepAwake)
        {
            *toggle = newer;
        }
    }

    /// Republishes the whole view model after a session ended on its own.
    pub(crate) fn finish_keep_awake_expiry(&self) {
        let view_model = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.refresh_command_results();
            guard.view_model()
        };
        // A snapshot, not an operation result: a running operation keeps its state.
        self.apply_refresh_result(Ok((view_model, String::new())), TargetedPanel::Full);
    }
}

impl ControllerState {
    pub(crate) fn run_keep_awake_operation(&mut self, command: KeepAwakeCommand) -> String {
        match command {
            KeepAwakeCommand::Start(duration) => match self.runtime.start_keep_awake(duration) {
                Some(Ok(_)) => "Keep awake started".to_owned(),
                Some(Err(error)) => format!("Keep awake failed: {error}"),
                None => "Keep awake is not available".to_owned(),
            },
            KeepAwakeCommand::Stop => {
                if self.runtime.stop_keep_awake() {
                    "Keep awake stopped".to_owned()
                } else {
                    "Keep awake is not available".to_owned()
                }
            }
            KeepAwakeCommand::SetChoice(duration) => {
                match self.runtime.set_keep_awake_choice(duration) {
                    Some(Ok(_)) => "Keep awake restarted".to_owned(),
                    Some(Err(error)) => format!("Keep awake failed: {error}"),
                    None => format!("Keep awake set to {}", duration.label()),
                }
            }
        }
    }
}
