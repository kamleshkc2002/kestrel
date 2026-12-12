//! Consent, scheduling, and results for the optional update check.

use std::time::SystemTime;

use kestrel_core::{ReleaseInfo, UpdateCheck, newest_offer};
use kestrel_platform::updates::UpdateFetchError;
use kestrel_services::update_install::InstallPhase;
use kestrel_services::updates::UpdateSnapshot;
use semver::Version;

use super::ApplicationRuntime;
use crate::UpdateCheckOutcome;
use crate::whats_new::CURRENT_VERSION;

impl ApplicationRuntime {
    pub fn update_check(&self) -> UpdateCheck {
        self.update_service.check()
    }

    pub fn update_snapshot(&self) -> UpdateSnapshot {
        self.update_service.snapshot()
    }

    /// Setup finished or was skipped, so the Overview card may ask.
    pub fn mark_setup_done(&mut self) {
        self.setup_done = true;
    }

    pub fn set_update_check(&mut self, check: UpdateCheck) {
        self.update_service.set_check(check);
    }

    pub fn update_check_enabled(&self) -> bool {
        self.update_service.is_enabled()
    }

    pub fn update_check_due(&self, now: SystemTime) -> bool {
        self.update_service.is_due(now)
    }

    /// Marks a check as running; `false` means consent is absent and nothing
    /// may be contacted.
    pub fn begin_update_check(&mut self, now: SystemTime) -> bool {
        self.update_service.begin_check(now)
    }

    /// A cancelled check records nothing new and only drops the in-progress
    /// status.
    pub fn cancel_update_check(&mut self) {
        self.update_service.cancel_check();
    }

    /// Records a finished check. A result that arrives after consent was
    /// withdrawn is ignored, and a failure keeps the last offer.
    pub fn finish_update_check(
        &mut self,
        now: SystemTime,
        result: Result<Vec<ReleaseInfo>, UpdateFetchError>,
    ) -> UpdateCheckOutcome {
        if !self.update_service.is_enabled() {
            return UpdateCheckOutcome::Ignored;
        }
        let outcome = match result {
            Ok(releases) => {
                let offer = newest_offer(&current_version(), &releases);
                match &offer {
                    Some(release) => {
                        log::debug!(
                            target: "kestrel.updates",
                            "an update is available: {}",
                            release.version
                        );
                        self.update_service
                            .record_success(now, Some(release.clone()));
                        UpdateCheckOutcome::Available(release.clone())
                    }
                    None => {
                        log::debug!(target: "kestrel.updates", "no newer release is published");
                        self.update_service.record_success(now, None);
                        UpdateCheckOutcome::UpToDate
                    }
                }
            }
            Err(error) => {
                log::warn!(target: "kestrel.updates", "update check failed: {error}");
                let message = error.to_string();
                self.update_service.record_failure(now, message.clone());
                UpdateCheckOutcome::Failed(message)
            }
        };
        self.persist_update_state();
        outcome
    }

    /// Writes the attempt that `begin_update_check` set, so the daily
    /// interval survives a crash and an unwritable state file is noticed
    /// before the network is contacted.
    pub fn record_update_attempt(&mut self) -> Result<(), String> {
        self.write_update_state()
    }

    /// Records a check that could not start, so a worker failure does not
    /// leave the state looking in progress.
    pub fn abandon_update_check(
        &mut self,
        now: SystemTime,
        message: impl Into<String>,
    ) -> UpdateCheckOutcome {
        if !self.update_service.is_enabled() {
            return UpdateCheckOutcome::Ignored;
        }
        let message = message.into();
        self.update_service.record_failure(now, message.clone());
        self.persist_update_state();
        UpdateCheckOutcome::Failed(message)
    }

    /// Hides the banner for the offered version; the tray and Settings keep it.
    pub fn dismiss_update(&mut self) -> bool {
        if !self.update_service.dismiss_available() {
            return false;
        }
        self.persist_update_state();
        true
    }

    /// The offered release, with its install assets when the check saw them.
    pub fn update_offer(&self) -> Option<ReleaseInfo> {
        self.update_service.offer().cloned()
    }

    /// Whether this launch may offer to update itself.
    pub fn can_self_update(&self) -> bool {
        self.update_service.can_self_update()
    }

    pub fn update_install_state(&self) -> InstallPhase {
        self.update_service.install_phase().clone()
    }

    /// An earlier AppImage waits beside the running one, so a rollback can
    /// restore it.
    pub fn previous_update_available(&self) -> bool {
        kestrel_platform::update_install::running_appimage().is_some_and(|current| {
            kestrel_platform::update_install::previous_version_available(&current)
        })
    }

    /// Starts a download after an explicit command; `false` means no offer
    /// with signed assets exists or a step is already running.
    pub fn begin_update_download(&mut self) -> bool {
        self.update_service.begin_install_download()
    }

    pub fn record_update_download_progress(&mut self, received: u64, total: u64) {
        self.update_service
            .record_download_progress(received, total);
    }

    pub fn begin_update_verify(&mut self) -> bool {
        self.update_service.begin_install_verify()
    }

    /// The signature matched the downloaded file and its trusted comment.
    pub fn finish_update_verify(&mut self, version: Version) -> bool {
        self.update_service.record_install_verified(version)
    }

    pub fn record_update_install_failure(&mut self, reason: impl Into<String>) {
        self.update_service.record_install_failure(reason);
    }

    /// A cancelled download returns the phase to Idle; the worker has
    /// already removed its temporary files.
    pub fn cancel_update_download(&mut self) {
        self.update_service.cancel_install();
    }

    /// The new AppImage replaced the running file; the restart is pending.
    pub fn finish_update_install(&mut self) -> bool {
        self.update_service.record_installed()
    }

    fn persist_update_state(&self) {
        if let Err(error) = self.write_update_state() {
            log::warn!(target: "kestrel.updates", "could not record the update check: {error}");
        }
    }

    fn write_update_state(&self) -> Result<(), String> {
        crate::update_state::write(
            self.update_state_path.as_deref(),
            &self.update_service.stored(),
        )
        .map_err(|error| error.to_string())
    }
}

pub(super) fn current_version() -> Version {
    Version::parse(CURRENT_VERSION).expect("the build version is valid semver")
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::Path,
        time::{Duration, UNIX_EPOCH},
    };

    use kestrel_core::{ApplicationConfiguration, UpdateCheck};
    use kestrel_services::updates::StoredUpdateState;

    use super::ApplicationRuntime;

    fn enabled_runtime(state_path: &Path) -> ApplicationRuntime {
        let mut runtime = ApplicationRuntime::new(
            &ApplicationConfiguration::default(),
            Some(state_path.to_path_buf()),
        )
        .expect("runtime builds");
        runtime.set_update_check(UpdateCheck::Enabled);
        runtime
    }

    #[test]
    fn the_attempt_reaches_the_state_file_before_any_result() {
        let directory = tempfile::TempDir::new().expect("temporary directory");
        let path = directory.path().join("update-check");
        let mut runtime = enabled_runtime(&path);
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert!(runtime.begin_update_check(now));
        runtime
            .record_update_attempt()
            .expect("the attempt is recorded");
        assert_eq!(
            crate::update_state::read(Some(&path)),
            StoredUpdateState {
                last_attempt: Some(now),
                ..StoredUpdateState::default()
            }
        );
    }

    #[test]
    fn the_given_state_path_is_loaded_before_any_attempt() {
        let directory = tempfile::TempDir::new().expect("temporary directory");
        let path = directory.path().join("update-check");
        let checked = UNIX_EPOCH + Duration::from_secs(1_699_999_000);
        crate::update_state::write(
            Some(&path),
            &StoredUpdateState {
                last_checked: Some(checked),
                ..StoredUpdateState::default()
            },
        )
        .expect("the stored state writes");
        let mut runtime = enabled_runtime(&path);
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert!(runtime.begin_update_check(now));
        runtime
            .record_update_attempt()
            .expect("the attempt is recorded");
        assert_eq!(
            crate::update_state::read(Some(&path)),
            StoredUpdateState {
                last_attempt: Some(now),
                last_checked: Some(checked),
                ..StoredUpdateState::default()
            }
        );
    }

    #[test]
    fn an_unwritable_state_path_reports_the_failure() {
        let directory = tempfile::TempDir::new().expect("temporary directory");
        let blocker = directory.path().join("blocker");
        fs::write(&blocker, b"not a directory").expect("the blocker file writes");
        let mut runtime = enabled_runtime(&blocker.join("update-check"));
        assert!(runtime.begin_update_check(UNIX_EPOCH + Duration::from_secs(1_700_000_000)));
        assert!(runtime.record_update_attempt().is_err());
    }
}
