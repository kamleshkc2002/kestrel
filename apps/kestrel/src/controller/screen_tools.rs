//! Screen tools: reading text or a QR code and picking a color, the selection
//! view, and the text-reading settings.

use std::{path::Path, rc::Rc};

use kestrel::{ApplicationCommand, ScreenToolRequest, ScreenToolsCommand, ScreenToolsSetting};

use super::{ApplicationController, ControllerOperation, ControllerState};
use crate::screen_selection;

/// Runs one screen tool command from the window, Settings, or the command line.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: ScreenToolsCommand) {
    match command {
        ScreenToolsCommand::Request(request) => controller.screen_tool_request(request),
        ScreenToolsCommand::SetSetting(setting) => controller.request_operation(
            ControllerOperation::ScreenToolsSetting(setting),
            "kestrel-screen-tools-setting",
        ),
    }
}

impl ApplicationController {
    /// Runs a screen tool request on the GTK thread; every call only signals the worker.
    fn screen_tool_request(&self, request: ScreenToolRequest) {
        if matches!(
            request,
            ScreenToolRequest::Select(_) | ScreenToolRequest::Cancel
        ) {
            // Only the selection view sends these, once, as it closes.
            self.selection_open.set(false);
        }
        let (result, screen_tools) = {
            let guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let result = match request {
                ScreenToolRequest::Begin(tool) => guard.runtime.begin_screen_tool(tool),
                ScreenToolRequest::Select(selection) => {
                    guard.runtime.select_screen_region(selection)
                }
                ScreenToolRequest::Cancel => {
                    guard.runtime.cancel_screen_tool();
                    Ok(())
                }
                ScreenToolRequest::Dismiss => {
                    guard.runtime.dismiss_screen_tool();
                    Ok(())
                }
            };
            (result, guard.runtime.screen_tools_view_model())
        };
        self.screen_tools_running.set(screen_tools.available);
        self.selection_pending.set(screen_tools.selecting);
        if let Some(view) = self.window.borrow().as_ref() {
            view.set_screen_tools(&screen_tools);
            if let Err(error) = result {
                view.show_message(&error);
            }
        }
    }

    /// Opens the selection view for a waiting frame once a window exists.
    pub(crate) fn open_pending_selection(&self) {
        let Some(tool) = self.selection_pending.get() else {
            return;
        };
        if self.selection_open.get() {
            return;
        }
        let window = self.window.borrow();
        let Some(view) = window.as_ref() else {
            return;
        };
        let frame = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runtime
            .screen_tool_frame();
        let Some(frame) = frame else {
            return;
        };
        self.selection_open.set(true);
        let commands = self.commands.clone();
        screen_selection::open(
            &view.window,
            screen_selection::SelectionPurpose::for_tool(tool),
            frame,
            move |choice| {
                let request = choice.map_or(ScreenToolRequest::Cancel, ScreenToolRequest::Select);
                let _ = commands.try_send(ApplicationCommand::ScreenTools(
                    ScreenToolsCommand::Request(request),
                ));
            },
        );
    }
}

impl ControllerState {
    pub(crate) fn set_screen_tools_setting(
        &mut self,
        setting: ScreenToolsSetting,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        let mut candidate = self.configuration.clone();
        let message = match setting {
            ScreenToolsSetting::OcrLanguage(language) => {
                let message = format!("Text is read with the {language} language data");
                candidate.screen_tools.ocr_language = language;
                message
            }
            ScreenToolsSetting::OcrTimeoutSeconds(seconds) => {
                candidate.screen_tools.ocr_timeout_seconds = seconds;
                format!("Reading text stops after {seconds} s")
            }
        };
        self.commit_configuration(candidate, config_path, message)
    }
}
