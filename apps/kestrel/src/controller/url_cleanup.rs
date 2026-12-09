//! Link cleanup: the automatic switch, the extra and per-site parameter
//! rules, and cleaning the link on the clipboard.

use std::{path::Path, rc::Rc};

use kestrel::UrlCleanupCommand;

use super::{ApplicationController, ControllerOperation, ControllerState};

/// Runs one link cleanup command from Settings or the command bar.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: UrlCleanupCommand) {
    if matches!(command, UrlCleanupCommand::CleanLink) {
        controller.request_operation(
            ControllerOperation::UrlCleanup(command),
            "kestrel-clean-link",
        );
    } else {
        controller.request_clipboard_operation(
            ControllerOperation::UrlCleanup(command),
            "kestrel-url-cleanup",
        );
    }
}

impl ControllerState {
    pub(crate) fn run_url_cleanup_operation(
        &mut self,
        command: UrlCleanupCommand,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        match command {
            UrlCleanupCommand::SetAutomatic(automatic) => {
                let mut candidate = self.configuration.clone();
                candidate.url_cleanup.automatic = automatic;
                self.commit_configuration(
                    candidate,
                    config_path,
                    format!(
                        "Automatic link cleanup {}",
                        if automatic { "enabled" } else { "disabled" }
                    ),
                )
            }
            UrlCleanupCommand::SetExtraGlobal(params) => {
                let mut candidate = self.configuration.clone();
                candidate.url_cleanup.extra_global = cleanup_params(params);
                self.commit_configuration(
                    candidate,
                    config_path,
                    "Link cleanup parameters updated".to_owned(),
                )
            }
            UrlCleanupCommand::SetSite {
                host,
                enabled,
                params,
            } => {
                let mut candidate = self.configuration.clone();
                let params = cleanup_params(params);
                match candidate
                    .url_cleanup
                    .sites
                    .iter_mut()
                    .find(|site| site.host.eq_ignore_ascii_case(&host))
                {
                    Some(site) => {
                        site.enabled = enabled;
                        site.params = params;
                    }
                    None => candidate
                        .url_cleanup
                        .sites
                        .push(kestrel_core::UrlSiteConfiguration {
                            host: host.clone(),
                            enabled,
                            params,
                        }),
                }
                self.commit_configuration(
                    candidate,
                    config_path,
                    format!(
                        "Link cleanup for {host} {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                )
            }
            UrlCleanupCommand::CleanLink => {
                let rules =
                    kestrel_core::UrlRules::from_configuration(&self.configuration.url_cleanup);
                Ok(match self.runtime.clean_clipboard_link(&rules) {
                    Ok(kestrel::CleanLinkOutcome::Removed(count)) => match count {
                        1 => "Removed 1 tracking parameter".to_owned(),
                        count => format!("Removed {count} tracking parameters"),
                    },
                    Ok(kestrel::CleanLinkOutcome::Nothing) => "Nothing to remove".to_owned(),
                    Ok(kestrel::CleanLinkOutcome::NotSingleLink) => {
                        "The clipboard does not hold a single link".to_owned()
                    }
                    Err(error) => format!("The clipboard could not be read: {error}"),
                })
            }
        }
    }
}

/// Trims parameter names and drops blank entries before they reach the config.
fn cleanup_params(params: Vec<String>) -> Vec<String> {
    params
        .into_iter()
        .filter_map(|param| {
            let param = param.trim();
            (!param.is_empty()).then(|| param.to_owned())
        })
        .collect()
}
