//! Keyboard layout change tracking and suppression policy.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

use kestrel_platform::{
    clipboard::ChangeWatchCancel,
    keyboard_layout::{KeyboardLayoutObservation, KeyboardLayoutSource},
};

/// One layout reading and whether it should be announced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardLayoutReading {
    pub name: String,
    /// False for the startup baseline and for a change Kestrel made itself.
    pub announced: bool,
}

/// The latest layout and a counter that changes whenever the reading does.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyboardLayoutSnapshot {
    pub reading: Option<KeyboardLayoutReading>,
    pub revision: u64,
    pub running: bool,
}

struct Shared {
    reading: Option<KeyboardLayoutReading>,
    revision: u64,
}

impl Shared {
    fn new() -> Self {
        Self {
            reading: None,
            revision: next_revision(),
        }
    }
}

fn next_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

struct Worker {
    cancel: ChangeWatchCancel,
    alive: Arc<AtomicBool>,
    handle: JoinHandle<Box<dyn KeyboardLayoutSource>>,
}

/// Owns one layout source thread and publishes its latest observation.
pub struct KeyboardLayoutService {
    source: Option<Box<dyn KeyboardLayoutSource>>,
    shared: Arc<Mutex<Shared>>,
    suppress_next: Arc<AtomicBool>,
    /// Called on the source thread when an announced reading is published.
    notify: Arc<dyn Fn() + Send + Sync>,
    worker: Option<Worker>,
}

impl KeyboardLayoutService {
    pub fn new(
        source: Box<dyn KeyboardLayoutSource>,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            source: Some(source),
            shared: Arc::new(Mutex::new(Shared::new())),
            suppress_next: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(notify),
            worker: None,
        }
    }

    /// Starts the source thread if it is not running. Returns whether it runs.
    pub fn start(&mut self) -> bool {
        if self.is_running() {
            return true;
        }
        if self.worker.is_some() {
            self.stop();
        }
        let Some(mut source) = self.source.take() else {
            return false;
        };
        let cancel = source.cancel_handle();
        let shared = Arc::clone(&self.shared);
        let suppress_next = Arc::clone(&self.suppress_next);
        let notify = Arc::clone(&self.notify);
        let alive = Arc::new(AtomicBool::new(true));
        let thread_alive = Arc::clone(&alive);
        {
            let mut state = lock(&shared);
            state.reading = None;
            state.revision = next_revision();
        }
        self.suppress_next.store(false, Ordering::Release);
        let thread = thread::Builder::new()
            .name("kestrel-keyboard-layout".to_owned())
            .spawn(move || {
                let stopped = source.run(&mut |observation| {
                    if record_observation(&shared, &suppress_next, observation) {
                        notify();
                    }
                    true
                });
                if !stopped {
                    log::debug!(
                        target: "overlay.keyboard_layout",
                        "keyboard layout change events ended"
                    );
                }
                thread_alive.store(false, Ordering::Release);
                source
            });
        match thread {
            Ok(handle) => {
                self.worker = Some(Worker {
                    cancel,
                    alive,
                    handle,
                });
                true
            }
            Err(error) => {
                log::debug!(
                    target: "overlay.keyboard_layout",
                    "the keyboard layout listener could not start: {error}"
                );
                false
            }
        }
    }

    /// Stops and joins the source thread, clearing the reading.
    pub fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.cancel.cancel();
            match worker.handle.join() {
                Ok(source) => self.source = Some(source),
                Err(_) => {
                    log::debug!(
                        target: "overlay.keyboard_layout",
                        "the keyboard layout listener stopped unexpectedly"
                    );
                }
            }
            worker.alive.store(false, Ordering::Release);
        }
        let mut state = lock(&self.shared);
        state.reading = None;
        state.revision = next_revision();
        self.suppress_next.store(false, Ordering::Release);
    }

    pub fn is_running(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| worker.alive.load(Ordering::Acquire))
    }

    pub fn snapshot(&self) -> KeyboardLayoutSnapshot {
        let state = lock(&self.shared);
        KeyboardLayoutSnapshot {
            reading: state.reading.clone(),
            revision: state.revision,
            running: self.is_running(),
        }
    }

    /// Marks the next layout change as Kestrel's own, so the overlay stays
    /// quiet about it. This is the seam for a future internal layout switch.
    pub fn suppress_next_change(&self) {
        self.suppress_next.store(true, Ordering::Release);
    }
}

impl Drop for KeyboardLayoutService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn lock(shared: &Arc<Mutex<Shared>>) -> std::sync::MutexGuard<'_, Shared> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn record_observation(
    shared: &Arc<Mutex<Shared>>,
    suppress_next: &AtomicBool,
    observation: KeyboardLayoutObservation,
) -> bool {
    let name = observation.short_name.trim();
    if name.is_empty() {
        return false;
    }
    let mut state = lock(shared);
    if state
        .reading
        .as_ref()
        .is_some_and(|reading| reading.name == name)
    {
        return false;
    }
    let baseline = state.reading.is_none() && observation.initial;
    let announced = if baseline {
        false
    } else {
        !suppress_next.swap(false, Ordering::AcqRel)
    };
    state.reading = Some(KeyboardLayoutReading {
        name: name.to_owned(),
        announced,
    });
    state.revision = next_revision();
    announced
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            mpsc::{self, Receiver, Sender},
        },
        time::{Duration, Instant},
    };

    use super::*;

    enum FakeAction {
        Observation(&'static str, bool),
        Cancel,
    }

    struct FakeSource {
        actions: Receiver<FakeAction>,
        cancel: Sender<FakeAction>,
        exited: Arc<AtomicBool>,
    }

    impl KeyboardLayoutSource for FakeSource {
        fn run(&mut self, changed: &mut dyn FnMut(KeyboardLayoutObservation) -> bool) -> bool {
            let result = loop {
                match self.actions.recv() {
                    Ok(FakeAction::Observation(name, initial)) => {
                        if !changed(KeyboardLayoutObservation {
                            short_name: name.to_owned(),
                            initial,
                        }) {
                            break true;
                        }
                    }
                    Ok(FakeAction::Cancel) => break true,
                    Err(_) => break false,
                }
            };
            self.exited.store(true, Ordering::Release);
            result
        }

        fn cancel_handle(&self) -> ChangeWatchCancel {
            let cancel = self.cancel.clone();
            ChangeWatchCancel::new(move || {
                let _ = cancel.send(FakeAction::Cancel);
            })
        }
    }

    fn fake_source() -> (
        Box<dyn KeyboardLayoutSource>,
        Sender<FakeAction>,
        Arc<AtomicBool>,
    ) {
        let (sender, receiver) = mpsc::channel();
        let exited = Arc::new(AtomicBool::new(false));
        let source = FakeSource {
            actions: receiver,
            cancel: sender.clone(),
            exited: Arc::clone(&exited),
        };
        (Box::new(source), sender, exited)
    }

    fn wait_for(
        service: &KeyboardLayoutService,
        check: impl Fn(&KeyboardLayoutSnapshot) -> bool,
    ) -> KeyboardLayoutSnapshot {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let snapshot = service.snapshot();
            if check(&snapshot) {
                return snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {snapshot:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn layout_changes_announce_the_new_short_name_and_internal_changes_stay_quiet() {
        use std::sync::atomic::AtomicUsize;

        let (source, actions, exited) = fake_source();
        let notified = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&notified);
        let mut service = KeyboardLayoutService::new(source, move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        assert!(service.start());
        assert!(service.is_running());

        actions
            .send(FakeAction::Observation("US", true))
            .expect("baseline is sent");
        let baseline = wait_for(&service, |snapshot| {
            snapshot
                .reading
                .as_ref()
                .is_some_and(|reading| reading.name == "US")
        });
        assert!(!baseline.reading.expect("baseline").announced);
        assert!(baseline.running);
        assert_eq!(
            notified.load(Ordering::SeqCst),
            0,
            "the startup baseline does not notify"
        );
        let baseline_revision = baseline.revision;

        // A duplicate observation is ignored before notifying.
        actions
            .send(FakeAction::Observation("US", false))
            .expect("duplicate is sent");
        actions
            .send(FakeAction::Observation("DE", false))
            .expect("change is sent");
        let changed = wait_for(&service, |snapshot| {
            snapshot
                .reading
                .as_ref()
                .is_some_and(|reading| reading.name == "DE")
        });
        assert!(changed.reading.expect("changed reading").announced);
        assert!(changed.revision > baseline_revision);
        assert_eq!(
            notified.load(Ordering::SeqCst),
            1,
            "each announced change notifies once and duplicates do not"
        );

        service.suppress_next_change();
        actions
            .send(FakeAction::Observation("FR (AZERTY)", false))
            .expect("internal change is sent");
        let internal = wait_for(&service, |snapshot| {
            snapshot
                .reading
                .as_ref()
                .is_some_and(|reading| reading.name == "FR (AZERTY)")
        });
        assert!(!internal.reading.expect("internal reading").announced);
        assert_eq!(
            notified.load(Ordering::SeqCst),
            1,
            "a suppressed change does not notify"
        );

        actions
            .send(FakeAction::Observation("US", false))
            .expect("later external change is sent");
        let external = wait_for(&service, |snapshot| {
            snapshot
                .reading
                .as_ref()
                .is_some_and(|reading| reading.name == "US")
        });
        assert!(external.reading.expect("external reading").announced);
        assert_eq!(notified.load(Ordering::SeqCst), 2);

        service.stop();
        assert!(exited.load(Ordering::Acquire));
        let stopped = service.snapshot();
        assert_eq!(stopped.reading, None);
        assert!(!stopped.running);
    }

    #[test]
    fn a_source_without_a_startup_baseline_announces_its_first_change() {
        let (source, actions, _exited) = fake_source();
        let mut service = KeyboardLayoutService::new(source, || {});
        assert!(service.start());
        actions
            .send(FakeAction::Observation("DE", false))
            .expect("first change is sent");
        let reading = wait_for(&service, |snapshot| snapshot.reading.is_some())
            .reading
            .expect("reading");
        assert_eq!(reading.name, "DE");
        assert!(reading.announced);
        service.stop();
    }
}
