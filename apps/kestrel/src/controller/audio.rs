//! Audio: mixer and microphone commands, and the audio settings and device
//! rankings.

use std::{path::Path, rc::Rc};

use kestrel::{AudioCommand, AudioPreferenceEdit, AudioSettingsCommand, MicrophoneCommand};

use super::{ApplicationController, ControllerOperation, ControllerState, TargetedPanel};

/// Runs one mixer command from the window, overlay, or command line.
pub(crate) fn dispatch_mixer(controller: &Rc<ApplicationController>, command: AudioCommand) {
    controller.request_operation(ControllerOperation::Audio(command), "kestrel-audio");
}

/// Runs one microphone command from the window, overlay, tray, or command line.
pub(crate) fn dispatch_microphone(
    controller: &Rc<ApplicationController>,
    command: MicrophoneCommand,
) {
    controller.request_targeted_operation(
        ControllerOperation::Microphone(command),
        "kestrel-microphone",
        TargetedPanel::Microphone,
    );
}

/// Runs one audio setting from Settings or a ranking change from the Audio page.
pub(crate) fn dispatch_settings(
    controller: &Rc<ApplicationController>,
    command: AudioSettingsCommand,
) {
    let (worker, panel) = match &command {
        AudioSettingsCommand::BoostPercent(_) => ("kestrel-audio-boost", None),
        AudioSettingsCommand::OutputSwitch(_) => ("kestrel-audio-output-switch", None),
        AudioSettingsCommand::DisconnectPolicy(_) => ("kestrel-audio-disconnect", None),
        AudioSettingsCommand::DisconnectVolumePercent(_) => {
            ("kestrel-audio-disconnect-volume", None)
        }
        AudioSettingsCommand::IncludeInactiveStreams(_) => ("kestrel-audio-inactive", None),
        AudioSettingsCommand::Preference(
            AudioPreferenceEdit::ExcludeApplication(_) | AudioPreferenceEdit::IncludeApplication(_),
        ) => ("kestrel-audio-exclusion", None),
        AudioSettingsCommand::Preference(_) => {
            ("kestrel-audio-preference", Some(TargetedPanel::Audio))
        }
    };
    let operation = ControllerOperation::AudioSettings(command);
    match panel {
        Some(panel) => controller.request_targeted_operation(operation, worker, panel),
        None => controller.request_operation(operation, worker),
    }
}

impl ControllerState {
    /// Runs one mixer command and reports its outcome.
    pub(crate) fn execute_audio(&mut self, command: AudioCommand) -> String {
        let summary = audio_command_summary(&command);
        match self.runtime.execute_audio_command(command) {
            Some(Ok(_)) => format!("{summary} updated"),
            Some(Err(failure)) => format!("{summary} failed: {}", failure.error),
            None => "The audio mixer is not running; enable audio.mixer first".to_owned(),
        }
    }

    pub(crate) fn execute_microphone(&mut self, command: MicrophoneCommand) -> String {
        match self.runtime.execute_microphone_command(command) {
            Some(Ok(_)) => "Microphone state updated".to_owned(),
            Some(Err(failure)) => format!("Microphone update failed: {}", failure.error),
            None => {
                "The microphone control is not running; enable audio.microphone first".to_owned()
            }
        }
    }

    pub(crate) fn run_audio_settings_operation(
        &mut self,
        command: AudioSettingsCommand,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        let mut candidate = self.configuration.clone();
        let message = match command {
            AudioSettingsCommand::BoostPercent(percent) => {
                candidate.audio.boost_percent = percent;
                format!("Audio boost ceiling set to {percent}%")
            }
            AudioSettingsCommand::OutputSwitch(mode) => {
                candidate.audio.output_switch = mode;
                format!("Output switching set to {}", mode.label())
            }
            AudioSettingsCommand::DisconnectPolicy(policy) => {
                candidate.audio.disconnect_policy = policy;
                format!("Disconnect policy set to {}", policy.label())
            }
            AudioSettingsCommand::DisconnectVolumePercent(percent) => {
                candidate.audio.disconnect_volume_percent = percent;
                format!("Disconnect volume set to {percent}%")
            }
            AudioSettingsCommand::IncludeInactiveStreams(include) => {
                candidate.audio.include_inactive_streams = include;
                format!(
                    "Inactive streams {}",
                    if include { "shown" } else { "hidden" }
                )
            }
            AudioSettingsCommand::Preference(edit) => {
                let message = match edit {
                    AudioPreferenceEdit::ExcludeApplication(_) => {
                        "Application left out of the mixer"
                    }
                    AudioPreferenceEdit::IncludeApplication(_) => {
                        "Application returned to mixer control"
                    }
                    _ => "Audio preferences updated",
                };
                if !edit.apply(&mut candidate.audio) {
                    return Ok("Audio preferences unchanged".to_owned());
                }
                message.to_owned()
            }
        };
        self.commit_configuration(candidate, config_path, message)
    }
}

fn audio_command_summary(command: &AudioCommand) -> &'static str {
    match command {
        AudioCommand::SetStreamVolume { .. } => "Stream volume",
        AudioCommand::SetStreamMute { .. } => "Stream mute",
        AudioCommand::MoveStream { .. } => "Stream routing",
        AudioCommand::SetOutputVolume { .. } => "Output volume",
        AudioCommand::SetOutputMute { .. } => "Output mute",
        AudioCommand::SetDefaultOutput { .. } => "Default output",
        AudioCommand::SetOutputPort { .. } => "Port switch",
        AudioCommand::CycleOutput { .. } => "Output cycle",
        AudioCommand::CycleOutputPort => "Port cycle",
    }
}
