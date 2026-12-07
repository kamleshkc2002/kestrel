//! Updates: the consent answer, scheduled and user checks, the banner, and
//! the self-update download, install, rollback, and restart.

use std::{
    cell::Cell,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    rc::Rc,
    sync::Arc,
    thread,
    time::{Duration, Instant, SystemTime},
};

use adw::{glib, prelude::*};
use async_channel::Receiver;
use kestrel::{ApplicationCommand, ApplicationViewModel, UpdateCheckOutcome, UpdatesCommand};
use kestrel_platform::cancellation::CancellationToken;
use kestrel_platform::update_install::{DownloadedUpdate, UpdateInstallErrorKind};
use kestrel_services::update_install::InstallPhase;

use super::{ApplicationController, ControllerOperation, ControllerState, TargetedPanel};

/// Repaint rate while a download reports progress.
const UPDATE_PROGRESS_REFRESH: Duration = Duration::from_millis(250);

/// Why an update check started. Only a user-started check reports its outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdateCheckTrigger {
    /// The startup or hourly timer; its result shows in the surfaces.
    Scheduled,
    /// Check now, or enabling the switch; its result also toasts.
    User,
}

/// Update commands that run as controller operations; the rest start their
/// own workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdatesOperation {
    SetCheck(kestrel_core::UpdateCheck),
    Dismiss,
}

/// Whether the check may contact GitHub after the attempt record's write
/// result. A scheduled check without a record would let every launch try
/// again; a user check was asked for, so it continues.
fn proceed_after_attempt(trigger: UpdateCheckTrigger, recorded: bool) -> bool {
    recorded || trigger == UpdateCheckTrigger::User
}

/// A finished update check's toast text, applied on the GTK thread, which
/// rebuilds the view model from current state. A cancelled check records
/// nothing and only clears the in-progress status.
pub(crate) struct UpdateCheckUpdate {
    message: String,
    cancelled: bool,
}

/// One event from the download, verify, or install worker, applied on the GTK
/// thread.
pub(crate) enum UpdateInstallUpdate {
    Progress {
        received: u64,
        total: u64,
    },
    /// The signature matched; the files wait for the install command.
    Downloaded {
        download: DownloadedUpdate,
    },
    Cancelled,
    Failed(String),
    Installed,
    RolledBack,
}

/// User checks report their result as a toast; scheduled ones stay in the
/// banner, the tray, and the Settings status.
fn update_check_message(trigger: UpdateCheckTrigger, outcome: UpdateCheckOutcome) -> String {
    match (trigger, outcome) {
        (UpdateCheckTrigger::Scheduled, _) | (_, UpdateCheckOutcome::Ignored) => String::new(),
        (UpdateCheckTrigger::User, UpdateCheckOutcome::UpToDate) => "Up to date".to_owned(),
        (UpdateCheckTrigger::User, UpdateCheckOutcome::Available(release)) => {
            format!("Kestrel {} is available", release.version)
        }
        (UpdateCheckTrigger::User, UpdateCheckOutcome::Failed(reason)) => {
            format!("The update check failed: {reason}")
        }
    }
}

/// Runs one update command from the banner, Settings, or the command bar.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: UpdatesCommand) {
    match command {
        UpdatesCommand::SetCheck(check) => controller.request_operation(
            ControllerOperation::Updates(UpdatesOperation::SetCheck(check)),
            "kestrel-update-consent",
        ),
        UpdatesCommand::CheckNow => controller.request_update_check(UpdateCheckTrigger::User),
        UpdatesCommand::Dismiss => controller.request_operation(
            ControllerOperation::Updates(UpdatesOperation::Dismiss),
            "kestrel-update-dismiss",
        ),
        UpdatesCommand::Download => controller.request_update_download(),
        UpdatesCommand::CancelDownload => controller.cancel_update_download(),
        UpdatesCommand::InstallAndRestart => controller.request_update_install_or_confirm(),
        UpdatesCommand::RollBack => controller.request_update_rollback(),
    }
}

/// Starts the scheduled checks: the first shortly after launch, never during
/// startup, then an hourly wake.
pub(crate) fn schedule_checks(controller: &Rc<ApplicationController>) {
    // The first enabled check starts shortly after launch, never in startup.
    if controller.update_check_enabled() {
        let weak_update_controller = Rc::downgrade(controller);
        glib::timeout_add_seconds_local(30, move || {
            if let Some(controller) = weak_update_controller.upgrade() {
                controller.request_update_check_if_due(UpdateCheckTrigger::Scheduled);
            }
            glib::ControlFlow::Break
        });
    }
    // The hourly wake decides from the last attempt, so a laptop that slept
    // through the daily mark checks shortly after waking.
    let weak_update_controller = Rc::downgrade(controller);
    glib::timeout_add_seconds_local(60 * 60, move || {
        if let Some(controller) = weak_update_controller.upgrade() {
            controller.request_update_check_if_due(UpdateCheckTrigger::Scheduled);
        }
        glib::ControlFlow::Continue
    });
}

/// Applies check results and download, install, and rollback events on the
/// GTK loop.
pub(crate) fn dispatch_results(
    controller: &Rc<ApplicationController>,
    check_receiver: Receiver<UpdateCheckUpdate>,
    install_receiver: Receiver<UpdateInstallUpdate>,
) {
    let weak_controller = Rc::downgrade(controller);
    glib::spawn_future_local(async move {
        while let Ok(update) = check_receiver.recv().await {
            let Some(controller) = weak_controller.upgrade() else {
                break;
            };
            controller.finish_update_check(update);
        }
    });
    let weak_controller = Rc::downgrade(controller);
    glib::spawn_future_local(async move {
        while let Ok(update) = install_receiver.recv().await {
            let Some(controller) = weak_controller.upgrade() else {
                break;
            };
            controller.finish_update_install_update(update);
        }
    });
}

impl ControllerState {
    pub(crate) fn run_updates_operation(
        &mut self,
        operation: UpdatesOperation,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        match operation {
            UpdatesOperation::SetCheck(check) => {
                let mut candidate = self.configuration.clone();
                candidate.updates.check = check;
                let message = match check {
                    kestrel::UpdateCheck::Enabled => "Update checks are on",
                    kestrel::UpdateCheck::Disabled => "Update checks are off",
                    kestrel::UpdateCheck::Unasked => "Update checks are not set",
                };
                let message =
                    self.commit_configuration(candidate, config_path, message.to_owned())?;
                if check == kestrel::UpdateCheck::Enabled
                    && self.runtime.update_check_due(SystemTime::now())
                {
                    let _ = self
                        .commands
                        .try_send(ApplicationCommand::Updates(UpdatesCommand::CheckNow));
                }
                Ok(message)
            }
            UpdatesOperation::Dismiss => {
                if self.runtime.dismiss_update() {
                    Ok("The update banner is hidden until a newer version appears".to_owned())
                } else {
                    Err("There is no update to dismiss".to_owned())
                }
            }
        }
    }
}

impl ApplicationController {
    /// Pushes the update item to the tray, if it is open.
    pub(crate) fn publish_tray_update(&self, view_model: &ApplicationViewModel) {
        let Some(sink) = self.tray_update.borrow().clone() else {
            return;
        };
        sink.publish(kestrel::TrayUpdate::from_view_model(view_model));
    }

    /// Cancels a running update check and waits for its worker, so curl's
    /// process group ends with the app. Joins outside the state lock because
    /// the worker's completion path takes it.
    pub(crate) fn stop_update_check(&self) {
        let Some((cancel, worker)) = self.update_worker.borrow_mut().take() else {
            return;
        };
        cancel.cancel();
        let _ = worker.join();
    }

    /// Starts an update check after consent, off the GTK thread and outside
    /// the state lock, so the window never waits for the network.
    fn request_update_check(&self, trigger: UpdateCheckTrigger) {
        if self.update_checking.replace(true) {
            return;
        }
        let (allowed, view_model) = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let allowed = guard.runtime.begin_update_check(SystemTime::now());
            (allowed, guard.view_model())
        };
        if !allowed {
            self.update_checking.set(false);
            return;
        }
        // Settings shows Checking while curl runs.
        self.apply_refresh_result(Ok((view_model, String::new())), TargetedPanel::Full);
        let state = Arc::clone(&self.state);
        let results = self.update_results.clone();
        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        let worker = thread::Builder::new()
            .name("kestrel-update-check".to_owned())
            .spawn(move || {
                // The attempt reaches disk before curl runs, so a crash or an
                // unwritable state file cannot make the next launch check again.
                let recorded = {
                    let mut guard = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.runtime.record_update_attempt()
                };
                if let Err(error) = recorded {
                    log::warn!(target: "kestrel.updates", "could not record the update check: {error}");
                    if !proceed_after_attempt(trigger, false) {
                        let message = format!("The update check could not be recorded: {error}");
                        let message = {
                            let mut guard = state
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            let outcome = guard
                                .runtime
                                .abandon_update_check(SystemTime::now(), message);
                            update_check_message(trigger, outcome)
                        };
                        let _ = results.send_blocking(UpdateCheckUpdate {
                            message,
                            cancelled: false,
                        });
                        return;
                    }
                }
                let result =
                    kestrel_platform::updates::fetch_releases(&worker_cancel).map(|releases| {
                        releases
                            .into_iter()
                            .filter_map(kestrel_platform::updates::RawRelease::into_release)
                            .collect::<Vec<_>>()
                    });
                if matches!(
                    &result,
                    Err(error) if error.kind == kestrel_platform::updates::UpdateFetchErrorKind::Cancelled
                ) {
                    // Quitting cancels the check; nothing new is recorded, and
                    // the GTK loop may already be gone.
                    let _ = results.try_send(UpdateCheckUpdate {
                        message: String::new(),
                        cancelled: true,
                    });
                    return;
                }
                let message = {
                    let mut guard = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let outcome = guard.runtime.finish_update_check(SystemTime::now(), result);
                    update_check_message(trigger, outcome)
                };
                let _ = results.send_blocking(UpdateCheckUpdate {
                    message,
                    cancelled: false,
                });
            });
        match worker {
            Ok(handle) => *self.update_worker.borrow_mut() = Some((cancel, handle)),
            Err(_) => {
                log::warn!(target: "kestrel.updates", "the update check worker could not start");
                let (view_model, outcome) = {
                    let mut guard = self
                        .state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let outcome = guard.runtime.abandon_update_check(
                        SystemTime::now(),
                        "The update check could not start.",
                    );
                    (guard.view_model(), outcome)
                };
                self.update_checking.set(false);
                let message = update_check_message(trigger, outcome);
                self.apply_refresh_result(Ok((view_model, message)), TargetedPanel::Full);
            }
        }
    }

    /// Applies the daily interval before a timer-triggered check.
    fn request_update_check_if_due(&self, trigger: UpdateCheckTrigger) {
        let due = {
            let guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.runtime.update_check_due(SystemTime::now())
        };
        if due {
            self.request_update_check(trigger);
        }
    }

    fn update_check_enabled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runtime
            .update_check_enabled()
    }

    fn finish_update_check(&self, update: UpdateCheckUpdate) {
        self.update_worker.borrow_mut().take();
        self.update_checking.set(false);
        // Settings may have changed while curl ran, so the window is built
        // from current state instead of the worker's snapshot.
        let view_model = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if update.cancelled {
                guard.runtime.cancel_update_check();
            }
            guard.view_model()
        };
        self.apply_refresh_result(Ok((view_model, update.message)), TargetedPanel::Full);
    }

    /// Starts the explicit download and signature check off the GTK thread.
    /// Reached only from the download command.
    fn request_update_download(&self) {
        if self.update_download_worker.borrow().is_some() {
            return;
        }
        let Some(current) = kestrel_platform::update_install::running_appimage() else {
            self.show_message("Kestrel can only update itself when it runs as an AppImage.");
            return;
        };
        let Some(dest_dir) = current.parent().map(Path::to_path_buf) else {
            self.show_message("Kestrel's folder cannot be updated.");
            return;
        };
        let prepared = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let offer = guard.runtime.update_offer();
            let assets = offer.as_ref().and_then(|offer| offer.install.clone());
            match (offer, assets) {
                (Some(offer), Some(assets)) => {
                    if guard.runtime.begin_update_download() {
                        Some((assets, offer.version, guard.view_model()))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        let Some((assets, version, view_model)) = prepared else {
            self.show_message("There is no update to download.");
            return;
        };
        self.apply_refresh_result(Ok((view_model, String::new())), TargetedPanel::Updates);
        let state = Arc::clone(&self.state);
        let results = self.update_install_results.clone();
        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        let worker = thread::Builder::new()
            .name("kestrel-update-download".to_owned())
            .spawn(move || {
                let progress_results = results.clone();
                let last_progress = Cell::new(u64::MAX);
                let progress = |received: u64, total: u64| {
                    if last_progress.get() == received {
                        return;
                    }
                    last_progress.set(received);
                    let _ = progress_results
                        .try_send(UpdateInstallUpdate::Progress { received, total });
                };
                let download = match kestrel_platform::update_install::download_update(
                    &assets,
                    &dest_dir,
                    &worker_cancel,
                    &progress,
                ) {
                    Ok(download) => download,
                    Err(error) if error.kind == UpdateInstallErrorKind::Cancelled => {
                        let _ = results.try_send(UpdateInstallUpdate::Cancelled);
                        return;
                    }
                    Err(error) => {
                        let message = error.to_string();
                        let mut guard = state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        guard.runtime.record_update_install_failure(message.clone());
                        drop(guard);
                        let _ = results.try_send(UpdateInstallUpdate::Failed(message));
                        return;
                    }
                };
                {
                    let mut guard = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.runtime.begin_update_verify();
                }
                if let Err(error) =
                    kestrel_platform::update_install::verify_update(&download, &assets.file_name)
                {
                    let message = error.to_string();
                    let mut guard = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.runtime.record_update_install_failure(message.clone());
                    drop(guard);
                    let _ = results.try_send(UpdateInstallUpdate::Failed(message));
                    return;
                }
                if worker_cancel.is_cancelled() {
                    // Quitting during verification: the guard removes the
                    // staged files as it drops.
                    drop(download);
                    let _ = results.try_send(UpdateInstallUpdate::Cancelled);
                    return;
                }
                {
                    let mut guard = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.runtime.finish_update_verify(version);
                }
                // A failed send returns the update; its guard removes the
                // staged files as the error drops.
                let _ = results.try_send(UpdateInstallUpdate::Downloaded { download });
            });
        match worker {
            Ok(handle) => *self.update_download_worker.borrow_mut() = Some((cancel, handle)),
            Err(_) => {
                log::warn!(
                    target: "kestrel.updates",
                    "the update download worker could not start"
                );
                self.record_update_failure("The update download could not start.");
                self.apply_update_refresh();
            }
        }
    }

    /// Cancels the running download; the worker removes its temporary files
    /// and reports the cancellation.
    fn cancel_update_download(&self) {
        if let Some((cancel, _)) = self.update_download_worker.borrow().as_ref() {
            cancel.cancel();
        }
    }

    /// Asks before restarting during a recording, whose take the quit path
    /// still saves.
    fn request_update_install_or_confirm(self: &Rc<Self>) {
        if !self.recording_running.get() {
            self.request_update_install();
            return;
        }
        let Some(window) = self
            .window
            .borrow()
            .as_ref()
            .map(|view| view.window.clone())
        else {
            self.request_update_install();
            return;
        };
        let dialog = adw::AlertDialog::builder()
            .heading("A recording is in progress")
            .body("Restarting stops it; what is recorded so far is saved.")
            .build();
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("stop-and-restart", "Stop and restart");
        dialog.set_response_appearance("stop-and-restart", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak_controller = Rc::downgrade(self);
        dialog.connect_response(None, move |dialog, response| {
            dialog.close();
            if response == "stop-and-restart" {
                if let Some(controller) = weak_controller.upgrade() {
                    controller.request_update_install();
                }
            }
        });
        dialog.present(Some(&window));
    }

    /// Installs the verified download and restarts into it.
    fn request_update_install(&self) {
        if self.update_install_worker.borrow().is_some() {
            return;
        }
        let phase = {
            let guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.runtime.update_install_state()
        };
        // Installed already means only the hand-off is left.
        if matches!(phase, InstallPhase::Installed { .. }) {
            self.restart_into_appimage();
            return;
        }
        let ready = matches!(phase, InstallPhase::Ready { .. });
        let Some(current) = kestrel_platform::update_install::running_appimage() else {
            self.show_message("Kestrel can only update itself when it runs as an AppImage.");
            return;
        };
        let Some(download) = self.downloaded_update.borrow_mut().take() else {
            self.show_message("There is no verified update to install.");
            return;
        };
        if !ready {
            *self.downloaded_update.borrow_mut() = Some(download);
            self.show_message("There is no verified update to install.");
            return;
        }
        let state = Arc::clone(&self.state);
        let results = self.update_install_results.clone();
        let worker = thread::Builder::new()
            .name("kestrel-update-install".to_owned())
            .spawn(move || {
                match kestrel_platform::update_install::install_update(&current, download) {
                    Ok(_) => {
                        {
                            let mut guard = state
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            guard.runtime.finish_update_install();
                        }
                        let _ = results.try_send(UpdateInstallUpdate::Installed);
                    }
                    Err(error) => {
                        let message = error.to_string();
                        let mut guard = state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        guard.runtime.record_update_install_failure(message.clone());
                        drop(guard);
                        let _ = results.try_send(UpdateInstallUpdate::Failed(message));
                    }
                }
            });
        match worker {
            Ok(handle) => *self.update_install_worker.borrow_mut() = Some(handle),
            Err(_) => {
                log::warn!(
                    target: "kestrel.updates",
                    "the update install worker could not start"
                );
                self.record_update_failure("The update could not be installed.");
                self.apply_update_refresh();
            }
        }
    }

    /// Restores the previous AppImage and restarts into it.
    fn request_update_rollback(&self) {
        if self.update_install_worker.borrow().is_some() {
            return;
        }
        let Some(current) = kestrel_platform::update_install::running_appimage() else {
            self.show_message("Kestrel can only restore itself when it runs as an AppImage.");
            return;
        };
        if !kestrel_platform::update_install::previous_version_available(&current) {
            self.show_message("There is no earlier version to restore.");
            return;
        }
        let state = Arc::clone(&self.state);
        let results = self.update_install_results.clone();
        let worker = thread::Builder::new()
            .name("kestrel-update-install".to_owned())
            .spawn(
                move || match kestrel_platform::update_install::roll_back(&current) {
                    Ok(()) => {
                        let _ = results.try_send(UpdateInstallUpdate::RolledBack);
                    }
                    Err(error) => {
                        let message = error.to_string();
                        let mut guard = state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        guard.runtime.record_update_install_failure(message.clone());
                        drop(guard);
                        let _ = results.try_send(UpdateInstallUpdate::Failed(message));
                    }
                },
            );
        match worker {
            Ok(handle) => *self.update_install_worker.borrow_mut() = Some(handle),
            Err(_) => {
                log::warn!(
                    target: "kestrel.updates",
                    "the update install worker could not start"
                );
                self.record_update_failure("The earlier version could not be restored.");
                self.apply_update_refresh();
            }
        }
    }

    /// Applies one worker event on the GTK thread.
    fn finish_update_install_update(self: &Rc<Self>, update: UpdateInstallUpdate) {
        match update {
            UpdateInstallUpdate::Progress { received, total } => {
                {
                    let mut guard = self
                        .state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard
                        .runtime
                        .record_update_download_progress(received, total);
                }
                self.schedule_update_progress_refresh();
            }
            UpdateInstallUpdate::Downloaded { download } => {
                self.update_download_worker.borrow_mut().take();
                *self.downloaded_update.borrow_mut() = Some(download);
                self.apply_update_refresh();
            }
            UpdateInstallUpdate::Cancelled => {
                self.update_download_worker.borrow_mut().take();
                {
                    let mut guard = self
                        .state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.runtime.cancel_update_download();
                }
                self.apply_update_refresh();
            }
            UpdateInstallUpdate::Failed(message) => {
                self.update_download_worker.borrow_mut().take();
                self.update_install_worker.borrow_mut().take();
                self.apply_update_refresh();
                self.show_message(&format!("The update could not be completed: {message}"));
            }
            UpdateInstallUpdate::Installed | UpdateInstallUpdate::RolledBack => {
                self.update_install_worker.borrow_mut().take();
                self.apply_update_refresh();
                self.restart_into_appimage();
            }
        }
    }

    fn record_update_failure(&self, message: &str) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.runtime.record_update_install_failure(message);
    }

    /// Repaints the update surfaces without rebuilding the other pages.
    fn apply_update_refresh(&self) {
        let view_model = self.current_view_model();
        self.apply_refresh_result(Ok((view_model, String::new())), TargetedPanel::Updates);
    }

    /// Progress repaints at most four times a second; the last event before
    /// the interval ends repaints once on schedule.
    fn schedule_update_progress_refresh(self: &Rc<Self>) {
        if self.update_progress_refresh_scheduled.get() {
            return;
        }
        let now = Instant::now();
        let due = self
            .update_progress_refreshed_at
            .get()
            .is_none_or(|last| now.duration_since(last) >= UPDATE_PROGRESS_REFRESH);
        if due {
            self.update_progress_refreshed_at.set(Some(now));
            self.apply_update_refresh();
            return;
        }
        self.update_progress_refresh_scheduled.set(true);
        let weak_controller = Rc::downgrade(self);
        glib::timeout_add_local_once(UPDATE_PROGRESS_REFRESH, move || {
            let Some(controller) = weak_controller.upgrade() else {
                return;
            };
            controller.update_progress_refresh_scheduled.set(false);
            controller
                .update_progress_refreshed_at
                .set(Some(Instant::now()));
            controller.apply_update_refresh();
        });
    }

    /// Launches the AppImage after this process exits, then quits through the
    /// normal path. A failed launch leaves the change installed for the next
    /// start.
    fn restart_into_appimage(&self) {
        let Some(current) = kestrel_platform::update_install::running_appimage() else {
            self.show_message("Restart Kestrel to finish.");
            return;
        };
        match spawn_after_exit(&current) {
            Ok(()) => {
                log::info!(target: "kestrel.updates", "restarting into the installed AppImage");
                let _ = self.commands.try_send(ApplicationCommand::Quit);
            }
            Err(_) => {
                log::warn!(
                    target: "kestrel.updates",
                    "the installed AppImage could not be launched"
                );
                self.show_message("The change is installed; restart Kestrel to use it.");
            }
        }
    }

    /// Cancels and joins the download worker, then drops every staged update
    /// the app will not install.
    pub(crate) fn stop_update_download(&self) {
        if let Some((cancel, worker)) = self.update_download_worker.borrow_mut().take() {
            cancel.cancel();
            let _ = worker.join();
        }
        // A completion queued while the app was quitting was never received;
        // dropping it lets its guard remove the staged files.
        while let Ok(update) = self.update_install_receiver.try_recv() {
            drop(update);
        }
        if let Some(download) = self.downloaded_update.borrow_mut().take() {
            drop(download);
        }
    }

    /// Waits for an install or rollback worker that is still running.
    pub(crate) fn stop_update_install(&self) {
        if let Some(worker) = self.update_install_worker.borrow_mut().take() {
            let _ = worker.join();
        }
    }
}

/// Launches the installed AppImage in its own session, so the replaced
/// process's exit cannot signal it, with no inherited standard streams.
fn spawn_after_exit(current: &Path) -> std::io::Result<()> {
    let mut command = Command::new(current);
    command
        .arg(kestrel::command_line::AFTER_EXIT_FLAG)
        .arg(std::process::id().to_string());
    // The old AppImage's mount disappears with this process, so its paths
    // must not follow the restart into the new one.
    if let Some(appdir) = std::env::var_os("APPDIR").filter(|value| !value.is_empty()) {
        command.env_clear();
        for (key, value) in kestrel_platform::update_install::sanitized_environment(
            std::env::vars_os(),
            Path::new(&appdir),
        ) {
            command.env(key, value);
        }
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `setsid` and the descriptor loop are async-signal-safe and touch
    // no memory shared with the parent; the child detaches from this terminal
    // session and drops every handle the new runtime must not inherit.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            mark_inherited_fds_cloexec();
            Ok(())
        });
    }
    let child = command.spawn()?;
    drop(child);
    Ok(())
}

/// Marks every descriptor above stdio close-on-exec before the exec.
///
/// The AppImage runtime keeps a handle on its mount, so an inherited copy
/// would keep the mount the old process used alive. Marking rather than
/// closing keeps std's exec-error pipe working until the exec.
fn mark_inherited_fds_cloexec() {
    // SAFETY: `close_range`, `getrlimit`, and `fcntl` are async-signal-safe,
    // and this runs after `fork` in the child.
    unsafe {
        if libc::syscall(
            libc::SYS_close_range,
            3_u32,
            u32::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        ) == 0
        {
            return;
        }
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        let bound = if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 {
            limit.rlim_cur.min(65_536) as u32
        } else {
            1_024
        };
        for fd in 3..=bound {
            let fd = fd as libc::c_int;
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn only_user_update_checks_ignore_a_failed_attempt_record() {
        use super::{UpdateCheckTrigger, proceed_after_attempt};

        for (trigger, recorded, expected) in [
            (UpdateCheckTrigger::Scheduled, true, true),
            (UpdateCheckTrigger::Scheduled, false, false),
            (UpdateCheckTrigger::User, true, true),
            (UpdateCheckTrigger::User, false, true),
        ] {
            assert_eq!(
                proceed_after_attempt(trigger, recorded),
                expected,
                "{trigger:?} with attempt recorded: {recorded}"
            );
        }
    }

    #[test]
    fn only_user_update_checks_report_their_outcome() {
        use super::{UpdateCheckOutcome, UpdateCheckTrigger, update_check_message};

        let release = kestrel_core::ReleaseInfo {
            version: semver::Version::parse("0.6.0-preview.5").expect("version parses"),
            url: "https://example.invalid/release".to_owned(),
            prerelease: true,
            install: None,
        };
        let available = UpdateCheckOutcome::Available(release);
        assert!(
            update_check_message(UpdateCheckTrigger::Scheduled, available.clone()).is_empty(),
            "a scheduled check stays quiet"
        );
        assert_eq!(
            update_check_message(UpdateCheckTrigger::User, UpdateCheckOutcome::UpToDate),
            "Up to date"
        );
        assert_eq!(
            update_check_message(UpdateCheckTrigger::User, available),
            "Kestrel 0.6.0-preview.5 is available"
        );
        assert_eq!(
            update_check_message(
                UpdateCheckTrigger::User,
                UpdateCheckOutcome::Failed("GitHub could not be reached.".to_owned())
            ),
            "The update check failed: GitHub could not be reached."
        );
        assert!(
            update_check_message(UpdateCheckTrigger::User, UpdateCheckOutcome::Ignored).is_empty(),
            "a result after consent was withdrawn stays quiet"
        );
    }

    #[test]
    fn a_restarted_child_does_not_inherit_open_handles() {
        use std::{
            fs::File,
            os::{fd::AsRawFd, unix::process::CommandExt},
            process::{Command, Stdio},
        };

        let marker = std::env::temp_dir().join(format!(
            "kestrel-inherited-fd-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .expect("the clock is after the epoch")
                .as_nanos()
        ));
        std::fs::write(&marker, b"").expect("the marker file writes");
        let file = File::open(&marker).expect("the marker opens");
        // `dup` drops the close-on-exec flag that `File` sets.
        let descriptor = unsafe { libc::dup(file.as_raw_fd()) };
        assert!(descriptor >= 3, "the marker must sit above stdio");

        let listing = |mark: bool| {
            let mut command = Command::new("/bin/sh");
            command
                .arg("-c")
                .arg("ls -l /proc/self/fd")
                .stdout(Stdio::piped());
            if mark {
                unsafe {
                    command.pre_exec(|| {
                        super::mark_inherited_fds_cloexec();
                        Ok(())
                    });
                }
            }
            let output = command.output().expect("the child runs");
            String::from_utf8(output.stdout).expect("the listing is UTF-8")
        };
        let path = marker.to_string_lossy();
        assert!(
            listing(false).contains(path.as_ref()),
            "the marker is inherited without the close-on-exec mark"
        );
        assert!(
            !listing(true).contains(path.as_ref()),
            "the marker must not reach the restarted copy"
        );

        unsafe { libc::close(descriptor) };
        std::fs::remove_file(&marker).expect("the marker is removed");
    }

    #[test]
    fn a_failed_exec_still_reaches_the_caller() {
        use std::{
            os::unix::process::CommandExt,
            process::{Command, Stdio},
        };

        let mut missing = Command::new("/nonexistent/kestrel-restart-check");
        missing
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            missing.pre_exec(|| {
                super::mark_inherited_fds_cloexec();
                Ok(())
            });
        }
        assert!(
            missing.spawn().is_err(),
            "a failed exec must not look like a started copy"
        );
    }
}
