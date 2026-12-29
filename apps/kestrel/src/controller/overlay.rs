//! Status overlay settings: which modules show and the accessory battery
//! levels.

use std::{path::Path, rc::Rc};

use kestrel::{OverlayCommand, OverlayModule};

use super::{ApplicationController, ControllerOperation, ControllerState};

/// Runs one status overlay setting from the Settings page, or applies a
/// keyboard layout change directly on the GTK thread.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: OverlayCommand) {
    if command == OverlayCommand::KeyboardLayoutChanged {
        controller.keyboard_layout_changed();
        return;
    }
    let thread = match command {
        OverlayCommand::SetModule { .. } => "kestrel-overlay-module",
        OverlayCommand::SetAccessoryLevels { .. } => "kestrel-accessory-levels",
        OverlayCommand::KeyboardLayoutChanged => unreachable!("handled above"),
    };
    controller.request_operation(ControllerOperation::Overlay(command), thread);
}

impl ApplicationController {
    /// Reads the latest layout snapshot once and shows an announced change.
    fn keyboard_layout_changed(&self) {
        let reading = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let snapshot = guard.runtime.keyboard_layout_snapshot();
            if snapshot.revision == guard.keyboard_layout_revision {
                return;
            }
            guard.keyboard_layout_revision = snapshot.revision;
            snapshot.reading
        };
        if let Some(reading) = reading.filter(|reading| reading.announced) {
            self.overlay.set_keyboard_layout(Some(reading));
        }
    }
}

impl ControllerState {
    pub(crate) fn run_overlay_operation(
        &mut self,
        command: OverlayCommand,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        match command {
            OverlayCommand::SetModule { module, shown } => {
                self.set_overlay_module(module, shown, config_path)
            }
            OverlayCommand::SetAccessoryLevels { warning, critical } => {
                self.set_accessory_levels(warning, critical, config_path)
            }
            OverlayCommand::KeyboardLayoutChanged => {
                Err("Keyboard layout changes are delivered directly".to_owned())
            }
        }
    }

    fn set_overlay_module(
        &mut self,
        module: OverlayModule,
        shown: bool,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        let mut candidate = self.configuration.clone();
        let name = match module {
            OverlayModule::Microphone => {
                candidate.overlay.microphone = shown;
                "The muted microphone"
            }
            OverlayModule::Recording => {
                candidate.overlay.recording = shown;
                "A running recording"
            }
            OverlayModule::Alerts => {
                candidate.overlay.alerts = shown;
                "The alerts module"
            }
            OverlayModule::Volume => {
                candidate.overlay.volume = shown;
                "The volume control"
            }
            OverlayModule::MicrophoneLevel => {
                candidate.overlay.microphone_level = shown;
                "The microphone level control"
            }
            OverlayModule::KeyboardLight => {
                candidate.overlay.keyboard_light = shown;
                "The keyboard light control"
            }
            OverlayModule::KeyboardLayout => {
                candidate.overlay.keyboard_layout = shown;
                "The keyboard layout indicator"
            }
            OverlayModule::Accessories => {
                candidate.overlay.accessories = shown;
                "The accessory batteries module"
            }
            OverlayModule::KeepAwake => {
                candidate.overlay.keep_awake = shown;
                "The keep awake time left"
            }
        };
        let message = format!(
            "{name} {} in the status overlay",
            if shown { "shows" } else { "no longer shows" }
        );
        self.commit_configuration(candidate, config_path, message)
    }

    fn set_accessory_levels(
        &mut self,
        warning: u8,
        critical: u8,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        if !kestrel_core::accessory_levels_valid(critical, warning) {
            return Err("The critical level must be lower than the warning level".to_owned());
        }
        let mut candidate = self.configuration.clone();
        candidate.overlay.accessory_warning = warning;
        candidate.overlay.accessory_critical = critical;
        self.commit_configuration(
            candidate,
            config_path,
            "Accessory battery levels updated".to_owned(),
        )
    }
}
