//! The scratchpad on the Notes page: its tabs, editor, export, and limits.

use std::path::Path;
use std::rc::Rc;

use kestrel::{ScratchpadCommand, ScratchpadLimit};

use crate::{ApplicationController, ControllerOperation, ControllerState, TargetedPanel};

/// Runs one scratchpad command from the Notes page or Settings.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: ScratchpadCommand) {
    match command {
        ScratchpadCommand::Update { .. } => controller.update_scratchpad(command),
        ScratchpadCommand::SetLimit(limit) => controller.request_operation(
            ControllerOperation::Scratchpad(ScratchpadCommand::SetLimit(limit)),
            "kestrel-scratchpad-limit",
        ),
        command => controller.request_targeted_operation(
            ControllerOperation::Scratchpad(command),
            "kestrel-scratchpad",
            TargetedPanel::Scratchpad,
        ),
    }
}

impl ApplicationController {
    fn update_scratchpad(&self, command: kestrel::ScratchpadCommand) {
        let model = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let kestrel::ScratchpadCommand::Update { id, text } = command else {
                return;
            };
            if let Err(error) = guard.runtime.scratchpad_update(id, text) {
                drop(guard);
                self.show_message(&error);
                return;
            }
            guard.runtime.scratchpad_view_model()
        };
        if let Some(view) = self.window.borrow().as_ref() {
            view.set_scratchpad_preview(&model);
        }
    }
}

impl ControllerState {
    /// Carries out a scratchpad command. A failed tab or note action becomes
    /// the reported message; a limit that cannot be saved is an error.
    pub(crate) fn run_scratchpad_operation(
        &mut self,
        command: ScratchpadCommand,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        let result = match command {
            ScratchpadCommand::SetLimit(limit) => {
                return self.set_scratchpad_limit(limit, config_path);
            }
            ScratchpadCommand::New(title) => self
                .runtime
                .scratchpad_create(title)
                .map(|_| "Scratchpad tab created".to_owned()),
            ScratchpadCommand::Rename { id, title } => self
                .runtime
                .scratchpad_rename(id, title)
                .map(|_| "Scratchpad tab renamed".to_owned()),
            ScratchpadCommand::Switch(id) => self
                .runtime
                .scratchpad_switch(id)
                .map(|_| "Scratchpad tab selected".to_owned()),
            ScratchpadCommand::Close(id) => self
                .runtime
                .scratchpad_close(id)
                .map(|_| "Scratchpad tab closed".to_owned()),
            ScratchpadCommand::Update { id, text } => self
                .runtime
                .scratchpad_update(id, text)
                .map(|_| String::new()),
            ScratchpadCommand::RemoveExpired => self
                .runtime
                .scratchpad_remove_expired()
                .map(|count| format!("Removed {count} expired scratchpad note(s)")),
            ScratchpadCommand::Export { id, destination } => self
                .runtime
                .scratchpad_export(id, &destination)
                .map(|_| format!("Saved {}", destination.display())),
        };
        Ok(result.unwrap_or_else(|error| error))
    }

    fn set_scratchpad_limit(
        &mut self,
        limit: ScratchpadLimit,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        let mut candidate = self.configuration.clone();
        let message = match limit {
            ScratchpadLimit::MaxNotes(notes) => {
                candidate.scratchpad.max_notes = notes;
                format!("The scratchpad keeps at most {notes} notes")
            }
            ScratchpadLimit::MaxNoteBytes(bytes) => {
                candidate.scratchpad.max_note_bytes = bytes;
                format!("Scratchpad notes hold at most {} KiB", bytes / 1024)
            }
            ScratchpadLimit::MaxAgeDays(0) => {
                candidate.scratchpad.max_age_days = 0;
                "Scratchpad notes never expire".to_owned()
            }
            ScratchpadLimit::MaxAgeDays(days) => {
                candidate.scratchpad.max_age_days = days;
                format!("Scratchpad notes expire after {days} days")
            }
        };
        self.commit_configuration(candidate, config_path, message)
    }
}
