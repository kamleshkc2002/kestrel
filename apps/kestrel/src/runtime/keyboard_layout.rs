//! Keyboard layout runtime source lifecycle and presentation.

use super::*;
use kestrel_services::keyboard_layout::KeyboardLayoutSnapshot;

impl ApplicationRuntime {
    /// Whether the status overlay itself is running.
    pub(super) fn overlay_is_running(&self) -> bool {
        self.registry
            .registrations()
            .any(|registration| registration.feature.id == OVERLAY_ID && registration.running)
    }

    /// Starts the layout listener while the overlay and its module are on, and
    /// stops it otherwise. Probing happens only when the module is wanted.
    pub(super) fn reconcile_keyboard_layout(&mut self) {
        let wanted = self.overlay_is_running() && self.keyboard_layout_enabled;
        if !wanted {
            if let Some(mut service) = self.keyboard_layout.take() {
                service.stop();
            }
            self.keyboard_layout_capability = None;
            return;
        }
        if self.keyboard_layout.is_some() || self.keyboard_layout_capability.is_some() {
            return;
        }
        let detection = (self.keyboard_layout_detection)();
        self.keyboard_layout_capability = Some(detection.capability());
        if let Some(source) = detection.into_source() {
            let mut service = KeyboardLayoutService::new(source, self.keyboard_layout_notifier());
            if service.start() {
                self.keyboard_layout = Some(service);
            }
        }
    }

    /// Replaces the session detection used for the layout source, so a test can
    /// point it at a private socket without changing the process environment.
    #[doc(hidden)]
    pub fn set_keyboard_layout_detection(
        &mut self,
        detect: impl Fn() -> KeyboardLayoutDetection + Send + Sync + 'static,
    ) {
        self.keyboard_layout_detection = Box::new(detect);
    }

    /// Builds the source-thread callback that queues one overlay update.
    fn keyboard_layout_notifier(&self) -> impl Fn() + Send + Sync + 'static {
        let sender = self.command_sender.clone();
        move || {
            if let Some(sender) = &sender {
                let _ = sender.try_send(ApplicationCommand::Overlay(
                    crate::OverlayCommand::KeyboardLayoutChanged,
                ));
            }
        }
    }

    /// The latest keyboard layout observation, for the controller tick.
    pub fn keyboard_layout_snapshot(&self) -> KeyboardLayoutSnapshot {
        self.keyboard_layout
            .as_ref()
            .map(KeyboardLayoutService::snapshot)
            .unwrap_or_default()
    }

    /// Allows a later capability refresh to probe again when the source is not
    /// running.
    pub(super) fn reset_keyboard_layout_capability(&mut self) {
        if self
            .keyboard_layout
            .as_ref()
            .is_some_and(|service| !service.is_running())
        {
            if let Some(mut service) = self.keyboard_layout.take() {
                service.stop();
            }
            self.keyboard_layout_capability = None;
        } else if self.keyboard_layout.is_none() {
            self.keyboard_layout_capability = None;
        }
    }

    /// Whether the keyboard layout listener is running now.
    pub fn keyboard_layout_running(&self) -> bool {
        self.keyboard_layout
            .as_ref()
            .is_some_and(KeyboardLayoutService::is_running)
            && self.overlay_is_running()
            && self.keyboard_layout_enabled
    }

    /// The Settings row and overlay feedback state for the layout module.
    pub(super) fn keyboard_layout_view_model(
        &self,
    ) -> crate::view_model::KeyboardLayoutModuleViewModel {
        let snapshot = self.keyboard_layout_snapshot();
        let running = self.keyboard_layout_running();
        let reading = running.then_some(snapshot.reading).flatten();
        crate::view_model::KeyboardLayoutModuleViewModel::from_capability(
            self.keyboard_layout_capability.as_ref(),
            running,
            reading,
        )
    }
}
