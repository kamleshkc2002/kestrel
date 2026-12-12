//! Link cleanup: the automatic switch, the extra and per-site parameter
//! rules, and cleaning the link on the clipboard.

use std::{path::Path, rc::Rc};

use kestrel::{CleanLinkOutcome, UrlCleanupCommand};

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
                    Ok(outcome) => clean_link_message(&outcome),
                    Err(error) => format!("The clipboard could not be read: {error}"),
                })
            }
        }
    }
}

/// The most parameter names the status line lists before summarizing the rest.
const CLEAN_LINK_NAME_LIMIT: usize = 3;

/// Describes one manual clean: what was removed, and that the clean link is
/// ready to paste. Parameter names are shown, never their values.
fn clean_link_message(outcome: &CleanLinkOutcome) -> String {
    match outcome {
        CleanLinkOutcome::Removed(names) => match names.as_slice() {
            [name] => format!("Clean link copied: removed {name}"),
            names => {
                let shown = names
                    .iter()
                    .take(CLEAN_LINK_NAME_LIMIT)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                let hidden = names.len().saturating_sub(CLEAN_LINK_NAME_LIMIT);
                let listed = if hidden == 0 {
                    shown
                } else {
                    format!("{shown}, and {hidden} more")
                };
                format!(
                    "Clean link copied: removed {} tracking parameters ({listed})",
                    names.len()
                )
            }
        },
        CleanLinkOutcome::Nothing => "Nothing to remove".to_owned(),
        CleanLinkOutcome::NotSingleLink => "The clipboard does not hold a single link".to_owned(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn removed(names: &[&str]) -> String {
        clean_link_message(&CleanLinkOutcome::Removed(
            names.iter().map(|name| (*name).to_owned()).collect(),
        ))
    }

    #[test]
    fn a_clean_names_what_it_removed_and_says_the_link_is_ready() {
        assert_eq!(
            removed(&["utm_source"]),
            "Clean link copied: removed utm_source"
        );
        assert_eq!(
            removed(&["utm_source", "utm_medium", "fbclid"]),
            "Clean link copied: removed 3 tracking parameters (utm_source, utm_medium, fbclid)"
        );
    }

    #[test]
    fn a_long_name_list_is_capped_and_the_rest_summarized() {
        assert_eq!(
            removed(&["utm_source", "utm_medium", "fbclid", "gclid"]),
            "Clean link copied: removed 4 tracking parameters (utm_source, utm_medium, fbclid, and 1 more)"
        );
        assert_eq!(
            removed(&["a", "b", "c", "d", "e"]),
            "Clean link copied: removed 5 tracking parameters (a, b, c, and 2 more)"
        );
    }

    #[test]
    fn nothing_and_not_a_single_link_keep_their_existing_messages() {
        assert_eq!(
            clean_link_message(&CleanLinkOutcome::Nothing),
            "Nothing to remove"
        );
        assert_eq!(
            clean_link_message(&CleanLinkOutcome::NotSingleLink),
            "The clipboard does not hold a single link"
        );
    }
}
