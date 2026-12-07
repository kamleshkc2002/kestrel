//! Monitoring: the readouts and their order, the monitoring settings, local
//! addresses, and the alert rules.

use std::{path::Path, rc::Rc};

use kestrel::MonitorCommand;

use crate::{ApplicationController, ControllerOperation, ControllerState, TargetedPanel};

/// Runs one monitoring command from the Monitoring page or its settings.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: MonitorCommand) {
    let worker = match command {
        MonitorCommand::ShowLocalAddresses(_) => {
            controller.request_targeted_operation(
                ControllerOperation::Monitor(command),
                "kestrel-local-addresses",
                TargetedPanel::Monitor,
            );
            return;
        }
        MonitorCommand::SetReadoutVisible { .. } => "kestrel-monitor-readout-visibility",
        MonitorCommand::SetSetting(_) => "kestrel-monitor-setting",
        MonitorCommand::MoveReadout { .. } => "kestrel-monitor-readout-movement",
        MonitorCommand::SetAlertEnabled { .. } => "kestrel-alert-enabled",
        MonitorCommand::SetAlertThreshold { .. } => "kestrel-alert-threshold",
        MonitorCommand::SetAlertSustain { .. } => "kestrel-alert-sustain",
    };
    controller.request_operation(ControllerOperation::Monitor(command), worker);
}

impl ControllerState {
    pub(crate) fn run_monitor_operation(
        &mut self,
        command: MonitorCommand,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        match command {
            MonitorCommand::SetReadoutVisible { readout, visible } => {
                let mut candidate = self.configuration.clone();
                if visible {
                    if !candidate.monitoring.readouts.contains(&readout) {
                        candidate.monitoring.readouts.push(readout);
                    }
                } else {
                    candidate
                        .monitoring
                        .readouts
                        .retain(|entry| *entry != readout);
                }
                self.commit_configuration(
                    candidate,
                    config_path,
                    format!(
                        "{} readout {}",
                        readout.label(),
                        if visible { "shown" } else { "hidden" }
                    ),
                )
            }
            MonitorCommand::SetSetting(setting) => {
                let mut candidate = self.configuration.clone();
                if !setting.apply(&mut candidate.monitoring) {
                    return Ok("Monitoring settings unchanged".to_owned());
                }
                self.commit_configuration(
                    candidate,
                    config_path,
                    "Monitoring settings updated".to_owned(),
                )
            }
            MonitorCommand::ShowLocalAddresses(shown) => {
                self.runtime.set_local_addresses_shown(shown);
                Ok(String::new())
            }
            MonitorCommand::MoveReadout { readout, direction } => {
                let mut candidate = self.configuration.clone();
                if !kestrel::move_entry(&mut candidate.monitoring.readouts, &readout, direction) {
                    return Ok(format!(
                        "{} readout is already at that boundary",
                        readout.label()
                    ));
                }
                self.commit_configuration(
                    candidate,
                    config_path,
                    "Monitor readout order updated".to_owned(),
                )
            }
            MonitorCommand::SetAlertEnabled { kind, enabled } => {
                let mut candidate = self.configuration.clone();
                candidate.monitoring.alerts.rule_mut(kind).enabled = enabled;
                self.commit_configuration(
                    candidate,
                    config_path,
                    format!(
                        "{} alerts {}",
                        kind.label(),
                        if enabled { "enabled" } else { "disabled" }
                    ),
                )
            }
            MonitorCommand::SetAlertThreshold { kind, threshold } => {
                let mut candidate = self.configuration.clone();
                candidate.monitoring.alerts.rule_mut(kind).threshold = threshold;
                self.commit_configuration(
                    candidate,
                    config_path,
                    format!("{} alert threshold updated", kind.label()),
                )
            }
            MonitorCommand::SetAlertSustain { kind, duration } => {
                let mut candidate = self.configuration.clone();
                candidate.monitoring.set_alert_sustain(kind, duration);
                self.commit_configuration(
                    candidate,
                    config_path,
                    format!("{} alert duration updated", kind.label()),
                )
            }
        }
    }
}
