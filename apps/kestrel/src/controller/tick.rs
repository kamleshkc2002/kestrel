//! The controller tick: deferred reads, result pacing, and alert delivery,
//! plus the loop that schedules the next tick and applies its result.

use std::{
    rc::{Rc, Weak},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use adw::glib;
use async_channel::Receiver;
use kestrel::view_model::{MicrophoneViewModel, ShortcutsViewModel, SpeedTestViewModel};
use kestrel::{
    ApplicationCommand, CaptureCommand, CaptureId, ClipboardViewModel, MonitorViewModel,
};
use kestrel_platform::notifications::{
    AlertNotification, AlertNotifier, CaptureNotificationAction, DesktopNotifier, NotificationEvent,
};
use kestrel_services::alerts::notification_text;

use super::capture::capture_follow_up_decision;
use super::shelf::shelf_capture_add;
use super::{ApplicationController, CLIPBOARD_SEARCH_LIMIT, ClipboardFingerprint, SharedState};

pub(crate) const TICK_INTERVAL: Duration = Duration::from_millis(250);
/// Poll interval when nothing is running or due; the tick still returns to
/// `TICK_INTERVAL` on the first tick that finds work.
pub(super) const TICK_IDLE_INTERVAL: Duration = Duration::from_secs(1);
/// Poll interval for mixer and microphone state, which other mixers and
/// hardware keys change externally.
const AUDIO_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
/// Poll interval while the overlay shows a control, so external changes appear
/// soon after they happen.
const AUDIO_FEEDBACK_INTERVAL: Duration = Duration::from_millis(500);
/// Poll interval for the applications offered to the System track.
const RECORDING_APPS_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
/// How often a timed keep-awake session checks its deadline and the countdown.
const KEEP_AWAKE_REFRESH_INTERVAL: Duration = Duration::from_secs(1);

/// Which deferred reads this tick performs.
#[derive(Debug, Clone, Copy, Default)]
struct TickDue {
    audio: bool,
    listeners: bool,
    keyboard_light: bool,
    keep_awake: bool,
    recording_apps: bool,
}
pub(crate) struct TickUpdate {
    monitor: Option<MonitorViewModel>,
    clipboard: Option<ClipboardViewModel>,
    /// Command results re-run because clipboard entries in them changed.
    command_bar: Option<kestrel::CommandBarViewModel>,
    audio: Option<kestrel::AudioViewModel>,
    microphone: Option<MicrophoneViewModel>,
    speed_test: Option<SpeedTestViewModel>,
    shortcuts: Option<ShortcutsViewModel>,
    capture: Option<kestrel::CaptureViewModel>,
    capture_notification: Option<(CaptureId, u32)>,
    capture_follow_up: Option<(CaptureId, kestrel::CaptureAfterScreenshot)>,
    processes: Option<kestrel::ProcessesViewModel>,
    listeners: Option<kestrel::ListenersViewModel>,
    screen_tools: Option<kestrel::ScreenToolsViewModel>,
    camera: Option<kestrel::CameraViewModel>,
    recording: Option<kestrel::RecordingViewModel>,
    keyboard_light: Option<kestrel::QuickToggleViewModel>,
    keep_awake: Option<kestrel::QuickToggleViewModel>,
    /// A timed keep-awake session just ended; every surface must refresh.
    keep_awake_expired: bool,
    /// The configured monitoring interval, which paces the next tick.
    monitor_interval: Duration,
}

/// Samples state and notifies while the controller lock is released.
fn run_tick(
    state: &SharedState,
    notifier: &dyn AlertNotifier,
    capture_notifier: &DesktopNotifier,
    tray: Option<&kestrel::TrayReadoutSink>,
    tray_keep_awake: Option<&kestrel::TrayKeepAwakeSink>,
    observed_at: Duration,
    due: TickDue,
) -> TickUpdate {
    let (
        updated,
        alerts,
        audio,
        microphone,
        speed_test,
        shortcuts,
        capture,
        capture_to_notify,
        capture_follow_up,
        processes,
        listeners,
        screen_tools,
        camera,
        recording,
        keyboard_light,
        keep_awake,
        keep_awake_expired,
        monitor_interval,
    ) = {
        let mut guard = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let monitor_interval =
            Duration::from_millis(guard.configuration.monitoring.refresh_interval_millis);
        let tick = guard.runtime.sample_monitor(observed_at);
        let controller = &mut *guard;
        let audio = (due.audio && controller.runtime.refresh_audio_mixer()).then(|| {
            controller
                .runtime
                .audio_view_model(&controller.configuration.audio)
        });
        let microphone = (due.audio && controller.runtime.refresh_microphone()).then(|| {
            controller
                .runtime
                .microphone_view_model(&controller.configuration.audio)
        });
        let keyboard_light = due
            .keyboard_light
            .then(|| controller.runtime.refresh_keyboard_light())
            .flatten();
        let keep_awake_expired = due.keep_awake
            && controller
                .runtime
                .expire_keep_awake(kestrel_platform::clock::boot_time());
        let keep_awake = (due.keep_awake || keep_awake_expired)
            .then(|| controller.runtime.keep_awake_view_model())
            .flatten();
        let generation = guard.runtime.speed_test_snapshot().generation;
        let speed_test = (generation != guard.speed_test_generation).then(|| {
            guard.speed_test_generation = generation;
            guard.runtime.speed_test_view_model()
        });
        // Portal registration finishes asynchronously, possibly after a dialog.
        let generation = guard.runtime.shortcut_status().generation;
        let shortcuts = (generation != guard.shortcut_generation).then(|| {
            guard.shortcut_generation = generation;
            guard.runtime.shortcuts_view_model()
        });
        guard.runtime.prune_captures();
        let snapshot = guard.runtime.capture_snapshot();
        let captured = match &snapshot.phase {
            kestrel_services::capture::CapturePhase::Captured { id } => Some(*id),
            _ => None,
        };
        let decision = capture_follow_up_decision(
            captured,
            guard.last_capture_follow_up,
            guard.configuration.capture.after_screenshot,
        );
        if let Some((id, _)) = decision {
            guard.last_capture_follow_up = Some(id);
        }
        let shelf_capture = shelf_capture_add(
            &guard.configuration.shelf,
            guard.runtime.shelf_is_running(),
            decision.map(|(id, _)| id),
        );
        if let Some(id) = shelf_capture {
            if guard.runtime.shelf_add_capture(id).is_err() {
                log::warn!(
                    target: kestrel_services::shelf::FEATURE_ID,
                    "the screenshot was not added to the shelf"
                );
            }
        }
        let (capture_to_notify, capture_follow_up) = match decision {
            Some((id, kestrel::CaptureAfterScreenshot::Notify)) => (Some(id), None),
            Some((id, kestrel::CaptureAfterScreenshot::Edit)) => {
                (None, Some((id, kestrel::CaptureAfterScreenshot::Edit)))
            }
            Some((_, kestrel::CaptureAfterScreenshot::Nothing)) | None => (None, None),
        };
        let generation = snapshot.generation;
        let capture = (generation != guard.capture_generation).then(|| {
            guard.capture_generation = generation;
            guard.runtime.capture_view_model()
        });
        let process_generation = guard.runtime.process_snapshot().generation;
        let processes = (process_generation != guard.process_generation).then(|| {
            guard.process_generation = process_generation;
            guard.runtime.processes_view_model(&guard.process_query)
        });
        let listeners = if due.listeners && guard.runtime.listeners_is_running() {
            let _ = guard.runtime.refresh_listeners();
            let generation = guard.runtime.listener_generation();
            (generation != guard.listener_generation).then(|| {
                guard.listener_generation = generation;
                guard.runtime.listeners_view_model()
            })
        } else {
            None
        };
        let generation = guard.runtime.screen_tools_snapshot().generation;
        let screen_tools = (generation != guard.screen_tools_generation).then(|| {
            guard.screen_tools_generation = generation;
            guard.runtime.screen_tools_view_model()
        });
        let generation = guard.runtime.camera_generation();
        let camera = (generation != guard.camera_generation).then(|| {
            guard.camera_generation = generation;
            guard.runtime.camera_view_model()
        });
        let generation = guard.runtime.recording_generation();
        let applications_changed =
            due.recording_apps && guard.runtime.refresh_recording_applications();
        let recording =
            (generation != guard.recording_generation || applications_changed).then(|| {
                guard.recording_generation = generation;
                guard.runtime.recording_view_model()
            });
        (
            matches!(
                tick.outcome,
                kestrel_services::system_monitor::RefreshOutcome::Updated
                    | kestrel_services::system_monitor::RefreshOutcome::PowerSourceChanged
            ),
            tick.alerts,
            audio,
            microphone,
            speed_test,
            shortcuts,
            capture,
            capture_to_notify,
            capture_follow_up,
            processes,
            listeners,
            screen_tools,
            camera,
            recording,
            keyboard_light,
            keep_awake,
            keep_awake_expired,
            monitor_interval,
        )
    };
    if keep_awake_expired {
        log::info!(target: "power.keep-awake", "timed session ended");
        if let Err(error) = notifier.notify(&AlertNotification {
            summary: "Keep awake ended".to_owned(),
            body: "Your computer can sleep and lock again.".to_owned(),
        }) {
            log::warn!(target: "power.keep-awake", "ended notification failed: {error}");
        }
    }
    if let (Some(sink), Some(toggle)) = (tray_keep_awake, keep_awake.as_ref()) {
        sink.publish(kestrel::TrayKeepAwake::from_refreshed(toggle));
    }
    let monitor = updated.then(|| deliver_alerts(state, notifier, alerts));
    if let (Some(tray), Some(monitor)) = (tray, monitor.as_ref()) {
        tray.publish(&monitor.tray);
    }
    let capture_notification = capture_to_notify.and_then(|id| {
        capture_notifier
            .notify_capture()
            .ok()
            .map(|notification_id| (id, notification_id))
    });
    let (clipboard, command_bar) = clipboard_tick_update(state);
    TickUpdate {
        monitor,
        clipboard,
        command_bar,
        audio,
        microphone,
        speed_test,
        shortcuts,
        capture,
        capture_notification,
        capture_follow_up,
        processes,
        listeners,
        screen_tools,
        camera,
        recording,
        keyboard_light,
        keep_awake,
        keep_awake_expired,
        monitor_interval,
    }
}

/// Delivers alerts outside the controller lock.
fn deliver_alerts(
    state: &SharedState,
    notifier: &dyn AlertNotifier,
    alerts: Vec<kestrel_services::alerts::AlertEvent>,
) -> MonitorViewModel {
    let deliveries = alerts
        .iter()
        .map(|event| {
            let (summary, body) = notification_text(event);
            let result = notifier
                .notify(&AlertNotification { summary, body })
                .map_err(|error| error.to_string());
            (event.kind(), result)
        })
        .collect::<Vec<_>>();

    let mut guard = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for (kind, result) in deliveries {
        guard.runtime.record_alert_delivery(kind, result);
    }
    guard.runtime.monitor_view_model(&guard.configuration)
}

fn clipboard_tick_update(
    state: &SharedState,
) -> (
    Option<ClipboardViewModel>,
    Option<kestrel::CommandBarViewModel>,
) {
    let mut guard = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let snapshot = guard.runtime.clipboard_snapshot();
    let fingerprint = ClipboardFingerprint::of(&snapshot);
    if guard.clipboard_fingerprint == Some(fingerprint) {
        return (None, None);
    }
    guard.clipboard_fingerprint = Some(fingerprint);
    // Refresh the explicit query so background captures appear in results.
    let refreshed = {
        let query = &guard.clipboard_query;
        guard
            .runtime
            .clipboard_search(query, CLIPBOARD_SEARCH_LIMIT)
    };
    if let Some(Ok(matches)) = refreshed {
        guard.clipboard_matches = matches;
    }
    if let Some(preview) = guard.clipboard_preview.as_ref() {
        if !guard
            .clipboard_matches
            .iter()
            .any(|matched| matched.id == preview.id)
        {
            guard.clipboard_preview = None;
        }
    }
    // A wipe, lock, or sleep must not leave clipboard previews in command results.
    let shows_clipboard = guard.command_results.iter().any(|result| {
        result.item.source == kestrel_services::command_bar::CommandSource::Clipboard
    });
    let command_bar = shows_clipboard.then(|| {
        guard.refresh_command_results();
        guard.view_model().command_bar
    });
    let clipboard = guard.runtime.clipboard_view_model(
        &guard.configuration,
        &guard.clipboard_query,
        &guard.clipboard_matches,
        guard.clipboard_preview.as_ref(),
    );
    (Some(clipboard), command_bar)
}

impl ApplicationController {
    pub(super) fn request_tick(&self) -> Duration {
        if self.refreshing.get() || self.monitoring.replace(true) {
            return TICK_INTERVAL;
        }
        let now = Instant::now();
        let overlay_modules = self.overlay_modules.get();
        let overlay_feedback = self.overlay_running.get()
            && (overlay_modules.volume || overlay_modules.microphone_level);
        // Hardware keys, other mixers, and device hotplug change audio externally.
        let audio_due = (self.microphone_running.get() || self.audio_mixer_running.get()) && {
            let interval = if overlay_feedback {
                AUDIO_FEEDBACK_INTERVAL
            } else {
                AUDIO_REFRESH_INTERVAL
            };
            let due = now.duration_since(self.audio_last_refresh.get()) >= interval;
            if due {
                self.audio_last_refresh.set(now);
            }
            due
        };
        let keyboard_light_due = self.overlay_running.get()
            && overlay_modules.keyboard_light
            && self.keyboard_light_running.get()
            && {
                let due = now.duration_since(self.keyboard_light_last_refresh.get())
                    >= AUDIO_FEEDBACK_INTERVAL;
                if due {
                    self.keyboard_light_last_refresh.set(now);
                }
                due
            };
        let keep_awake_due = self.keep_awake_running.get() && self.keep_awake_timed.get() && {
            let due = now.duration_since(self.keep_awake_last_refresh.get())
                >= KEEP_AWAKE_REFRESH_INTERVAL;
            if due {
                self.keep_awake_last_refresh.set(now);
            }
            due
        };
        let listeners_due = self.listeners_running.get() && {
            let due =
                now.duration_since(self.listener_last_refresh.get()) >= Duration::from_secs(2);
            if due {
                self.listener_last_refresh.set(now);
            }
            due
        };
        let recording_apps_due = self.recording_running.get() && {
            let due = now.duration_since(self.recording_apps_last_refresh.get())
                >= RECORDING_APPS_REFRESH_INTERVAL;
            if due {
                self.recording_apps_last_refresh.set(now);
            }
            due
        };
        let responsive = overlay_feedback
            || (self.overlay_running.get()
                && overlay_modules.keyboard_light
                && self.keyboard_light_running.get())
            || self.selection_open.get()
            || self.selection_pending.get().is_some()
            || self.speed_test_running.get()
            || self.capture_running.get()
            || self.camera_running.get()
            || self.recording_running.get();
        let next_interval = if responsive {
            TICK_INTERVAL
        } else if self.monitor_running.get() {
            // Sampling sets the pace, but other polls need at least 1 Hz.
            self.monitor_interval.get().min(TICK_IDLE_INTERVAL)
        } else {
            TICK_IDLE_INTERVAL
        };
        if !self.monitor_running.get()
            && !self.clipboard_running.get()
            && !self.speed_test_running.get()
            && !self.shortcuts_running.get()
            && !self.capture_running.get()
            && !self.processes_running.get()
            && !self.listeners_running.get()
            && !self.screen_tools_running.get()
            && !self.camera_running.get()
            && !self.recording_running.get()
            && !audio_due
            && !keyboard_light_due
            && !keep_awake_due
            && !recording_apps_due
        {
            self.monitoring.set(false);
            return TICK_IDLE_INTERVAL;
        }
        let state = Arc::clone(&self.state);
        let notifier = Arc::clone(&self.notifier);
        let capture_notifier = Arc::clone(&self.capture_notifier);
        let tray = self.tray.borrow().clone();
        let tray_keep_awake = self.tray_keep_awake.borrow().clone();
        let results = self.tick_results.clone();
        let observed_at = self.monitor_started_at.elapsed();
        let due = TickDue {
            audio: audio_due,
            listeners: listeners_due,
            keyboard_light: keyboard_light_due,
            keep_awake: keep_awake_due,
            recording_apps: recording_apps_due,
        };
        let worker = thread::Builder::new()
            .name("kestrel-tick".to_owned())
            .spawn(move || {
                let update = run_tick(
                    &state,
                    notifier.as_ref(),
                    capture_notifier.as_ref(),
                    tray.as_ref(),
                    tray_keep_awake.as_ref(),
                    observed_at,
                    due,
                );
                let _ = results.send_blocking(update);
            });
        if worker.is_err() {
            self.monitoring.set(false);
        }
        next_interval
    }

    fn finish_tick(&self, update: TickUpdate) {
        self.monitoring.set(false);
        let TickUpdate {
            monitor,
            clipboard,
            command_bar,
            audio,
            microphone,
            speed_test,
            shortcuts,
            capture,
            capture_notification,
            capture_follow_up,
            processes,
            listeners,
            screen_tools,
            camera,
            recording,
            keyboard_light,
            keep_awake,
            keep_awake_expired,
            monitor_interval,
        } = update;
        self.monitor_interval.set(monitor_interval);
        if let Some((id, notification_id)) = capture_notification {
            self.notification_captures
                .borrow_mut()
                .insert(notification_id, id);
        }
        for event in self.capture_notifier.take_events() {
            match event {
                NotificationEvent::ActionInvoked {
                    notification_id,
                    action,
                } => {
                    if let Some(id) = self.notification_captures.borrow().get(&notification_id) {
                        let action = match action {
                            CaptureNotificationAction::Open => kestrel::CaptureFollowUpAction::Open,
                            CaptureNotificationAction::Edit => kestrel::CaptureFollowUpAction::Edit,
                            CaptureNotificationAction::Copy => kestrel::CaptureFollowUpAction::Copy,
                        };
                        let _ = self.commands.try_send(ApplicationCommand::Capture(
                            CaptureCommand::FollowUp { id: *id, action },
                        ));
                    }
                }
                NotificationEvent::NotificationClosed { notification_id } => {
                    self.notification_captures
                        .borrow_mut()
                        .remove(&notification_id);
                }
            }
        }
        if let Some((id, after)) = capture_follow_up {
            if after == kestrel::CaptureAfterScreenshot::Edit {
                let _ =
                    self.commands
                        .try_send(ApplicationCommand::Capture(CaptureCommand::FollowUp {
                            id,
                            action: kestrel::CaptureFollowUpAction::Edit,
                        }));
            }
        }
        if let Some(screen_tools) = &screen_tools {
            self.screen_tools_running.set(screen_tools.available);
            self.selection_pending.set(screen_tools.selecting);
            let needs_window = screen_tools.selecting.is_some() || screen_tools.result.is_some();
            if needs_window && self.window.borrow().is_none() {
                // A command-line request finished with no window; the next tick shows it.
                let _ = self.commands.try_send(ApplicationCommand::PresentWindow);
            }
        }
        self.open_pending_selection();
        if let Some(recording) = &recording {
            self.recording_running.set(recording.running);
            if !recording.choosing_area {
                // The worker took the answer; a later choice opens a new view.
                self.recording_area_open.set(false);
            } else if self.window.borrow().is_none() {
                let _ = self.commands.try_send(ApplicationCommand::PresentWindow);
            }
        }
        self.open_recording_area();
        if let Some(microphone) = &microphone {
            self.overlay.set_microphone(microphone);
        }
        if let Some(audio) = &audio {
            self.overlay.set_audio(audio);
        }
        if let Some(keyboard_light) = &keyboard_light {
            self.overlay.set_keyboard_light(keyboard_light);
        }
        if let Some(keep_awake) = &keep_awake {
            // A snapshot read before a newer state must not overwrite it.
            if self.keep_awake_stamp_is_current(keep_awake.keep_awake_stamp) {
                self.last_keep_awake_stamp.set(keep_awake.keep_awake_stamp);
                *self.last_keep_awake.borrow_mut() = Some(keep_awake.clone());
                self.keep_awake_timed.set(
                    keep_awake
                        .keep_awake
                        .as_ref()
                        .is_some_and(|controls| controls.timed),
                );
                self.overlay.set_keep_awake(keep_awake);
                if let Some(view) = self.window.borrow().as_ref() {
                    view.set_keep_awake(keep_awake);
                }
            }
        }
        if let Some(recording) = &recording {
            self.overlay.set_recording(recording);
            self.publish_tray_recording(recording);
        }
        if let Some(monitor) = &monitor {
            self.overlay.set_monitor(monitor);
        }
        if let (Some(command_bar), Some(surface)) = (&command_bar, self.floating.borrow().as_ref())
        {
            surface.set_command_bar(command_bar);
        }
        // An expiry ends the session outside a command, so rebuild every
        // surface as a finished command would.
        if keep_awake_expired {
            self.finish_keep_awake_expiry();
        }
        let window = self.window.borrow();
        let Some(view) = window.as_ref() else {
            return;
        };
        if let Some(screen_tools) = screen_tools {
            view.set_screen_tools(&screen_tools);
        }
        if let Some(camera) = camera {
            self.camera_running.set(camera.running);
            view.set_camera(&camera);
        }
        if let Some(recording) = recording {
            view.set_recording(&recording);
        }
        if let Some(monitor) = monitor {
            self.monitor_running.set(monitor.running);
            view.set_monitor(&monitor);
        }
        if let Some(clipboard) = clipboard {
            self.clipboard_running.set(clipboard.running);
            view.set_clipboard(&clipboard);
        }
        if let Some(command_bar) = command_bar {
            view.set_command_bar(&command_bar);
        }
        if let Some(audio) = audio {
            view.set_audio(&audio);
        }
        if let Some(microphone) = microphone {
            view.set_microphone(&microphone);
        }
        if let Some(speed_test) = speed_test {
            view.set_speed_test(&speed_test);
        }
        if let Some(shortcuts) = shortcuts {
            view.set_shortcuts(&shortcuts);
        }
        if let Some(capture) = capture {
            self.capture_running.set(capture.running);
            view.set_capture(&capture);
        }
        if let Some(processes) = processes {
            self.processes_running.set(processes.running);
            view.set_processes(&processes);
        }
        if let Some(listeners) = listeners {
            self.listeners_running.set(listeners.running);
            view.set_listeners(&listeners);
        }
    }
}

/// Runs the next tick after `interval`; each tick chooses the following pace,
/// so an idle app stops waking four times a second.
pub(crate) fn schedule_tick(controller: Weak<ApplicationController>, interval: Duration) {
    glib::timeout_add_local_once(interval, move || {
        let Some(controller) = controller.upgrade() else {
            return;
        };
        let next = controller.request_tick();
        schedule_tick(Rc::downgrade(&controller), next);
    });
}

pub(crate) fn dispatch_tick_results(
    controller: &Rc<ApplicationController>,
    receiver: Receiver<TickUpdate>,
) {
    let controller = Rc::downgrade(controller);
    glib::spawn_future_local(async move {
        while let Ok(monitor) = receiver.recv().await {
            let Some(controller) = controller.upgrade() else {
                break;
            };
            controller.finish_tick(monitor);
        }
    });
}
