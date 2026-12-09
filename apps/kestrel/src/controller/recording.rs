//! Screen recording: start, stop, and area requests, the area view, the trim
//! editor, the tray stop item, and the recording defaults.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::thread;

use adw::glib;
use kestrel::{ApplicationCommand, RecordingCommand};

use super::{ApplicationController, ControllerOperation, ControllerState};
use crate::screen_selection;

/// Runs one recording command from the window, overlay, tray, or command line.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: RecordingCommand) {
    match command {
        RecordingCommand::Request(request) => controller.recording_request(request),
        RecordingCommand::Trim(take) => controller.open_trim(take),
        RecordingCommand::SetSetting(setting) => controller.request_operation(
            ControllerOperation::SetRecordingSetting(setting),
            "kestrel-recording-setting",
        ),
    }
}

impl ApplicationController {
    /// Pushes the stop item and tooltip, only when the recording phase changes.
    pub(crate) fn publish_tray_recording(&self, recording: &kestrel::RecordingViewModel) {
        let Some(sink) = self.tray_recording.borrow().clone() else {
            return;
        };
        sink.publish(kestrel::TrayRecording::from_recording(recording));
    }

    /// Runs a recording request on the GTK thread; requests only signal the
    /// recording worker.
    fn recording_request(&self, request: kestrel::RecordingRequest) {
        // The area view stays marked open until a tick shows the worker left
        // ChoosingArea, so it is never opened twice for one frame.
        let (result, recording) = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let result = guard.runtime.recording_request(request);
            (result, guard.runtime.recording_view_model())
        };
        self.recording_running.set(recording.running);
        self.overlay.set_recording(&recording);
        self.publish_tray_recording(&recording);
        if !recording.choosing_area {
            self.recording_area_open.set(false);
        }
        if let Some(view) = self.window.borrow().as_ref() {
            view.set_recording(&recording);
            if let Err(error) = result {
                view.show_message(&error);
            }
        }
    }

    /// Reads the take's length off the GTK thread, then opens the trim editor.
    fn open_trim(self: &Rc<Self>, take: std::path::PathBuf) {
        let (results, receiver) = async_channel::bounded(1);
        let state = Arc::clone(&self.state);
        let path = take.clone();
        let spawned = thread::Builder::new()
            .name("kestrel-recording-trim".to_owned())
            .spawn(move || {
                let trim = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .runtime
                    .recording_trim(&path);
                let trim = trim.and_then(|take| take.load());
                let _ = results.send_blocking(trim);
            });
        if spawned.is_err() {
            log::warn!("kestrel-recording-trim could not start");
            self.show_message("The recording could not be opened");
            return;
        }
        let controller = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Ok(trim) = receiver.recv().await else {
                return;
            };
            let window = controller.window.borrow();
            let Some(view) = window.as_ref() else {
                return;
            };
            match trim {
                Ok((duration, preview)) => view.open_trim(take, duration, preview),
                Err(error) => view.show_message(&error),
            }
        });
    }

    /// Opens the area view while the recording waits for an area.
    pub(crate) fn open_recording_area(&self) {
        if self.recording_area_open.get() {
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
            .recording_area_frame();
        let Some(frame) = frame else {
            return;
        };
        self.recording_area_open.set(true);
        let commands = self.commands.clone();
        screen_selection::open(
            &view.window,
            screen_selection::SelectionPurpose::RECORD_AREA,
            frame,
            move |choice| {
                let request = match choice {
                    Some(kestrel::Selection::Region(region)) => {
                        kestrel::RecordingRequest::ChooseArea(region)
                    }
                    Some(kestrel::Selection::Pixel { .. }) | None => {
                        kestrel::RecordingRequest::Cancel
                    }
                };
                let _ = commands.try_send(ApplicationCommand::Recording(
                    RecordingCommand::Request(request),
                ));
            },
        );
    }
}

impl ControllerState {
    pub(crate) fn set_recording_setting(
        &mut self,
        setting: kestrel::RecordingSetting,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        let mut candidate = self.configuration.clone();
        let message = match setting {
            kestrel::RecordingSetting::Framerate(framerate) => {
                candidate.recording.framerate = framerate;
                format!("Recordings use {framerate} frames per second")
            }
            kestrel::RecordingSetting::Cursor(cursor) => {
                candidate.recording.cursor = cursor;
                format!(
                    "The pointer is {} recordings",
                    if cursor { "drawn into" } else { "left out of" }
                )
            }
            kestrel::RecordingSetting::Track(track, enabled) => {
                match track {
                    kestrel::AudioTrack::System => candidate.recording.system_audio = enabled,
                    kestrel::AudioTrack::Microphone => {
                        candidate.recording.microphone = enabled;
                    }
                }
                format!(
                    "{} is {} recordings",
                    track.label(),
                    if enabled { "added to" } else { "left out of" }
                )
            }
            kestrel::RecordingSetting::SystemAudioApplication(application) => {
                let message = if application.is_some() {
                    "System audio records one application"
                } else {
                    "System audio records all apps"
                };
                candidate.recording.system_audio_app = application;
                message.to_owned()
            }
        };
        self.commit_configuration(candidate, config_path, message)
    }
}
