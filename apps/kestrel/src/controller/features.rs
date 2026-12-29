//! Feature switches, presets, first-launch setup, and quick toggles: the
//! Feature Hub, Overview, Settings, setup, and the command line.

use std::{path::Path, rc::Rc, time::SystemTime};

use kestrel::{
    ApplicationCommand, FeaturesCommand, FocusTarget, QuickToggleId, UpdatesCommand, setup,
};

use super::{ApplicationController, ControllerOperation, ControllerState, persist};

/// Runs one feature switch, preset, setup, or quick toggle command.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: FeaturesCommand) {
    let worker = match &command {
        FeaturesCommand::QuickToggle(_) | FeaturesCommand::FlipQuickToggle(_) => {
            "kestrel-quick-toggle"
        }
        FeaturesCommand::SetFeatureEnabled { .. } => "kestrel-feature-change",
        FeaturesCommand::ApplyPreset(_) => "kestrel-preset-change",
        FeaturesCommand::FinishSetup { .. } => "kestrel-setup-finish",
        FeaturesCommand::SkipSetup => "kestrel-setup-skip",
        FeaturesCommand::UndoPreset => "kestrel-preset-undo",
    };
    controller.request_operation(ControllerOperation::Features(command), worker);
}

impl ControllerState {
    /// Runs one feature command and reports its outcome.
    pub(crate) fn run_features_operation(
        &mut self,
        command: FeaturesCommand,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        match command {
            FeaturesCommand::QuickToggle(command) => {
                let label = command.id.label();
                Ok(match self.runtime.execute_quick_toggle_command(command) {
                    Some(Ok(_)) => format!("{label} updated"),
                    Some(Err(error)) => format!("{label} failed: {error}"),
                    None => format!("{label} is not available"),
                })
            }
            FeaturesCommand::FlipQuickToggle(id) => Ok(self.flip_quick_toggle(id)),
            FeaturesCommand::SetFeatureEnabled {
                feature_id,
                enabled,
            } => self.set_feature_enabled(feature_id, enabled, config_path),
            FeaturesCommand::ApplyPreset(preset) => {
                let old = self.configuration.clone();
                let snapshot = self
                    .runtime
                    .apply_preset(&mut self.configuration, preset)
                    .map_err(|error| {
                        self.restore_configuration(old.clone());
                        format!("Could not apply the {} preset: {error:?}", preset.label())
                    })?;
                if let Err(error) = persist(config_path, &self.configuration) {
                    self.restore_configuration(old);
                    return Err(format!("Preset was not saved: {error}"));
                }
                self.preset_snapshot = Some(snapshot);
                Ok(format!("{} preset applied", preset.label()))
            }
            FeaturesCommand::FinishSetup {
                preset,
                left_off,
                update_check,
            } => {
                let old = self.configuration.clone();
                let snapshot = self
                    .runtime
                    .apply_setup(&mut self.configuration, preset, &left_off)
                    .map_err(|error| {
                        self.restore_configuration(old.clone());
                        format!("Could not apply setup: {error:?}")
                    })?;
                self.configuration.updates.check = update_check;
                self.runtime.set_update_check(update_check);
                if let Err(error) = persist(config_path, &self.configuration) {
                    self.restore_configuration(old);
                    return Err(format!("Setup was not saved: {error}"));
                }
                if preset.is_some() {
                    self.preset_snapshot = Some(snapshot);
                }
                self.runtime.mark_setup_done();
                setup::record_done(setup::state_path().as_deref());
                if update_check == kestrel::UpdateCheck::Enabled
                    && self.runtime.update_check_due(SystemTime::now())
                {
                    let _ = self
                        .commands
                        .try_send(ApplicationCommand::Updates(UpdatesCommand::CheckNow));
                }
                match preset {
                    Some(preset) => Ok(format!("{} is on. Undo it in Settings.", preset.label())),
                    None => {
                        let _ = self
                            .commands
                            .try_send(ApplicationCommand::Focus(FocusTarget::FeatureHub));
                        Ok(String::new())
                    }
                }
            }
            FeaturesCommand::SkipSetup => {
                self.runtime.mark_setup_done();
                setup::record_done(setup::state_path().as_deref());
                Ok(String::new())
            }
            FeaturesCommand::UndoPreset => {
                let Some(snapshot) = self.preset_snapshot.take() else {
                    return Err("There is no feature preset to undo".to_owned());
                };
                let old = self.configuration.clone();
                let snapshot_for_error = snapshot.clone();
                if let Err(error) = self.runtime.undo_preset(&mut self.configuration, snapshot) {
                    self.preset_snapshot = Some(snapshot_for_error);
                    self.restore_configuration(old);
                    return Err(format!("Could not undo the feature preset: {error:?}"));
                }
                if let Err(error) = persist(config_path, &self.configuration) {
                    self.preset_snapshot = Some(snapshot_for_error);
                    self.restore_configuration(old);
                    return Err(format!("Preset undo was not saved: {error}"));
                }
                Ok("Feature preset undone".to_owned())
            }
        }
    }

    fn set_feature_enabled(
        &mut self,
        feature_id: String,
        enabled: bool,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        let label = self
            .runtime
            .registrations()
            .find(|registration| registration.feature.id == feature_id)
            .map_or_else(
                || feature_id.clone(),
                |registration| registration.feature.label.to_owned(),
            );
        let old = self.configuration.clone();
        let mut candidate = old.clone();
        if let Err(error) = candidate.set_feature_enabled(feature_id.clone(), enabled) {
            return Err(format!("Could not change {label}: {error:?}"));
        }
        self.runtime
            .apply_configuration(&candidate)
            .map_err(|error| {
                self.restore_configuration(old.clone());
                format!("Could not apply the change to {label}: {error:?}")
            })?;
        if let Err(error) = persist(config_path, &candidate) {
            self.restore_configuration(old);
            return Err(format!("Feature change was not saved: {error}"));
        }
        self.configuration = candidate;
        self.preset_snapshot = None;
        Ok(format!("{label} is {}", if enabled { "on" } else { "off" }))
    }

    /// Flips a quick toggle from its observed state; an unobserved toggle turns on.
    fn flip_quick_toggle(&mut self, id: QuickToggleId) -> String {
        use kestrel_platform::quick_toggles::QuickToggleControl;
        let currently_enabled = self
            .runtime
            .quick_toggle_snapshots()
            .find(|snapshot| snapshot.id == id)
            .and_then(|snapshot| snapshot.observation.as_ref())
            .is_some_and(|observation| match &observation.control {
                QuickToggleControl::Switch { enabled, .. } => *enabled,
                QuickToggleControl::Level { percentage } => *percentage > 0,
                QuickToggleControl::Actions(_) => false,
            });
        let label = id.label();
        if id == QuickToggleId::KeepAwake {
            if currently_enabled {
                self.runtime.stop_keep_awake();
                return format!("{label} stopped");
            }
            let choice = self.runtime.keep_awake_choice();
            return match self.runtime.start_keep_awake(choice) {
                Some(Ok(_)) => format!("{label} started"),
                Some(Err(error)) => format!("{label} failed: {error}"),
                None => format!("{label} is not available"),
            };
        }
        let command = kestrel::QuickToggleCommand {
            id,
            mutation: kestrel::QuickToggleMutation::SetEnabled(!currently_enabled),
            confirmation_token: None,
        };
        match self.runtime.execute_quick_toggle_command(command) {
            Some(Ok(_)) => format!("{label} toggled"),
            Some(Err(error)) => format!("{label} failed: {error}"),
            None => format!("{label} is not available"),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::controller::{ControllerState, feature_focus_target};
    use kestrel::{ApplicationRuntime, FocusTarget};
    use kestrel_core::ApplicationConfiguration;
    use kestrel_platform::{applications::FEATURE_ID as COMMAND_BAR_ID, snippets};

    #[test]
    fn running_a_feature_command_switches_and_saves_it() {
        let directory = tempfile::TempDir::new().expect("temporary configuration folder");
        let path = directory.path().join("config.toml");

        let mut configuration = ApplicationConfiguration::default();
        configuration
            .set_feature_enabled(COMMAND_BAR_ID, true)
            .expect("the command bar feature ID is valid");
        configuration
            .set_feature_enabled(snippets::FEATURE_ID, true)
            .expect("the snippets feature ID is valid");
        let mut runtime = ApplicationRuntime::new(&configuration, None)
            .expect("built-in features have valid IDs");
        runtime.start();

        let (commands, _receiver) = async_channel::unbounded();
        let mut state = ControllerState {
            runtime,
            commands,
            configuration,
            warnings: Vec::new(),
            preset_snapshot: None,
            clipboard_query: String::new(),
            clipboard_matches: Vec::new(),
            clipboard_preview: None,
            clipboard_fingerprint: None,
            speed_test_generation: 0,
            shortcut_generation: 0,
            capture_generation: 0,
            last_capture_follow_up: None,
            process_query: String::new(),
            process_generation: 0,
            listener_generation: 0,
            screen_tools_generation: 0,
            camera_generation: 0,
            recording_generation: 0,
            keyboard_layout_revision: 0,
            snippet_query: String::new(),
            snippet_matches: Vec::new(),
            snippet_draft: None,
            snippet_draft_error: None,
            command_query: "snippets".to_owned(),
            command_results: Vec::new(),
        };
        state.refresh_command_results();
        assert_eq!(
            state.command_results[0].item.action,
            kestrel_services::command_bar::CommandAction::OpenFeature {
                feature_id: snippets::FEATURE_ID.to_owned(),
            },
            "the feature's page leads its switch"
        );

        let toggle_id = state
            .command_results
            .iter()
            .find(|result| {
                matches!(
                    &result.item.action,
                    kestrel_services::command_bar::CommandAction::SetFeatureEnabled {
                        feature_id,
                        enabled: false,
                    } if feature_id == snippets::FEATURE_ID
                )
            })
            .expect("the switch result is offered")
            .item
            .id
            .clone();

        assert_eq!(
            state.run_command_result(&toggle_id, Some(&path)),
            "Snippets is off"
        );
        assert!(!state.configuration.feature_enabled(snippets::FEATURE_ID));
        let saved = kestrel::load(&path)
            .expect("the saved configuration loads")
            .configuration;
        assert!(!saved.feature_enabled(snippets::FEATURE_ID));

        let enable_id = state
            .command_results
            .iter()
            .find(|result| {
                matches!(
                    &result.item.action,
                    kestrel_services::command_bar::CommandAction::SetFeatureEnabled {
                        feature_id,
                        enabled: true,
                    } if feature_id == snippets::FEATURE_ID
                )
            })
            .expect("the switch back on is offered")
            .item
            .id
            .clone();
        assert_eq!(
            state.run_command_result(&enable_id, Some(&path)),
            "Snippets is on"
        );
        assert!(state.configuration.feature_enabled(snippets::FEATURE_ID));
        let saved = kestrel::load(&path)
            .expect("the saved configuration loads")
            .configuration;
        assert!(saved.feature_enabled(snippets::FEATURE_ID));
        assert_eq!(
            feature_focus_target(snippets::FEATURE_ID),
            FocusTarget::Snippets
        );
    }
}
