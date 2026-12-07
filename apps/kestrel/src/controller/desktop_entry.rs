//! The applications-menu entry: adding it from Overview or Settings,
//! dismissing the offer, and removing the entry Kestrel wrote.

use std::rc::Rc;

use kestrel::DesktopEntryCommand;

use super::{ApplicationController, ControllerOperation, ControllerState};

/// Runs one applications-menu command from Settings or Overview.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: DesktopEntryCommand) {
    let worker_name = match command {
        DesktopEntryCommand::Add => "kestrel-desktop-entry-add",
        DesktopEntryCommand::Dismiss => "kestrel-desktop-entry-dismiss",
        DesktopEntryCommand::Remove => "kestrel-desktop-entry-remove",
    };
    controller.request_operation(ControllerOperation::DesktopEntry(command), worker_name);
}

impl ControllerState {
    pub(crate) fn run_desktop_entry_operation(
        &mut self,
        command: DesktopEntryCommand,
    ) -> Result<String, String> {
        match command {
            DesktopEntryCommand::Add => {
                self.runtime.add_desktop_entry().map_err(|error| {
                    format!("Could not add Kestrel to the applications menu: {error}")
                })?;
                Ok("Kestrel is now in the applications menu".to_owned())
            }
            DesktopEntryCommand::Dismiss => {
                self.runtime.dismiss_desktop_entry().map_err(|error| {
                    format!("Could not hide the applications-menu offer: {error}")
                })?;
                Ok("Kestrel will not be added to the applications menu".to_owned())
            }
            DesktopEntryCommand::Remove => {
                self.runtime.remove_desktop_entry().map_err(|error| {
                    format!("Could not remove Kestrel from the applications menu: {error}")
                })?;
                Ok("Kestrel was removed from the applications menu".to_owned())
            }
        }
    }
}
