//! A private `dbus-daemon` serving fake desktop objects for tests.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use zbus::blocking::connection::Builder;

type Serve = Box<dyn FnOnce(Builder<'static>) -> zbus::Result<Builder<'static>> + Send>;

pub(crate) struct PrivateBus {
    pub(crate) address: String,
    stop: Arc<AtomicBool>,
    daemon: Child,
    thread: Option<thread::JoinHandle<()>>,
}

impl PrivateBus {
    /// Starts a bus on which a connection owning `name` serves what `serve`
    /// adds; `None` when `dbus-daemon` is missing. The bus owns the daemon
    /// from the moment it spawns, so a start that fails part-way stops it.
    pub(crate) fn start(
        name: &'static str,
        serve: impl FnOnce(Builder<'static>) -> zbus::Result<Builder<'static>> + Send + 'static,
    ) -> Option<Self> {
        Self::start_observed(name, serve, |_| {})
    }

    /// [`Self::start`], handing `spawned` the daemon's process ID once it runs.
    fn start_observed(
        name: &'static str,
        serve: impl FnOnce(Builder<'static>) -> zbus::Result<Builder<'static>> + Send + 'static,
        spawned: impl FnOnce(u32),
    ) -> Option<Self> {
        let Ok(daemon) = Command::new("dbus-daemon")
            .args(["--session", "--print-address", "--nofork"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            crate::test_support::skip("dbus-daemon is not available");
            return None;
        };
        spawned(daemon.id());
        let mut bus = Self {
            address: String::new(),
            stop: Arc::new(AtomicBool::new(false)),
            daemon,
            thread: None,
        };
        BufReader::new(bus.daemon.stdout.take().expect("piped stdout"))
            .read_line(&mut bus.address)
            .expect("read the private bus address");
        bus.address.truncate(bus.address.trim_end().len());
        assert!(!bus.address.is_empty(), "dbus-daemon printed an address");
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker_address = bus.address.clone();
        let worker_stop = Arc::clone(&bus.stop);
        let serve: Serve = Box::new(serve);
        let thread = thread::Builder::new()
            .name("kestrel-test-bus".to_owned())
            .spawn(move || {
                let connection = Builder::address(worker_address.as_str())
                    .and_then(|builder| builder.name(name))
                    .and_then(serve)
                    .and_then(|builder| builder.build());
                let connection = match connection {
                    Ok(connection) => connection,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error.to_string()));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                while !worker_stop.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(5));
                }
                let _ = connection.close();
            })
            .expect("spawn the fake service");
        bus.thread = Some(thread);
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("fake service starts")
            .expect("fake service owns its name");
        Some(bus)
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::AtomicU32;

    #[test]
    fn a_fake_service_that_cannot_start_stops_its_daemon() {
        let pid = Arc::new(AtomicU32::new(0));
        let observed = Arc::clone(&pid);
        let start = std::panic::catch_unwind(move || {
            PrivateBus::start_observed(
                "org.example.Unavailable",
                |_| Err(zbus::Error::Failure("forced start failure".to_owned())),
                move |spawned| observed.store(spawned, Ordering::Release),
            )
        });
        let pid = pid.load(Ordering::Acquire);
        if pid == 0 {
            return; // dbus-daemon is missing, so nothing was spawned.
        }
        assert!(start.is_err(), "a service that cannot start fails the test");
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "the daemon is stopped and reaped"
        );
    }
}
