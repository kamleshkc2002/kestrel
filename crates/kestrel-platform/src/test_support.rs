//! Helpers for tests that need a tool or service the machine may lack.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use zbus::zvariant::OwnedObjectPath;

/// Set to `1` to make a missing test tool fail the test instead of skipping
/// it; CI sets it so a runner change cannot silently stop tests from running.
pub const REQUIRE_TEST_TOOLS: &str = "KESTREL_REQUIRE_TEST_TOOLS";

/// Reports that a test cannot run here because of `reason`, such as a
/// missing Xvfb or PulseAudio server; the caller then returns early. Panics
/// instead when [`REQUIRE_TEST_TOOLS`] is `1`.
pub fn skip(reason: &str) {
    if std::env::var_os(REQUIRE_TEST_TOOLS).is_some_and(|value| value == "1") {
        panic!("{REQUIRE_TEST_TOOLS}=1 but this test cannot run: {reason}");
    }
    eprintln!("skipping: {reason}");
}

/// A throwaway `gnome-keyring-daemon` on its own `dbus-daemon`. Both run with
/// a cleared environment whose home, runtime, data, and config directories sit
/// in one temporary directory, so a test never reaches the user's session bus
/// or keyring.
pub struct PrivateKeyring {
    address: String,
    directory: PathBuf,
    daemons: Vec<Child>,
}

impl PrivateKeyring {
    /// Starts the daemons with an unlocked default `login` collection; `None`,
    /// through [`skip`], when either daemon is not installed. The keyring owns
    /// each daemon from the moment it spawns, so a start that fails part-way
    /// stops them and removes the directory.
    pub fn start() -> Option<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let mut keyring = Self {
            address: String::new(),
            directory: std::env::temp_dir().join(format!(
                "kestrel-keyring-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            )),
            daemons: Vec::new(),
        };
        for name in ["home", "run", "data", "config"] {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(keyring.directory.join(name))
                .expect("create the private keyring directories");
        }

        let Ok(mut bus) = keyring
            .command("dbus-daemon")
            .args(["--session", "--print-address", "--nofork"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            skip("dbus-daemon is not available");
            return None;
        };
        let stdout = bus.stdout.take().expect("piped stdout");
        keyring.daemons.push(bus);
        BufReader::new(stdout)
            .read_line(&mut keyring.address)
            .expect("read the private bus address");
        keyring.address.truncate(keyring.address.trim_end().len());
        assert!(
            !keyring.address.is_empty(),
            "dbus-daemon printed an address"
        );

        let Ok(mut secrets) = keyring
            .command("gnome-keyring-daemon")
            .args(["--foreground", "--unlock", "--components=secrets"])
            .env("DBUS_SESSION_BUS_ADDRESS", &keyring.address)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            skip("gnome-keyring-daemon is not available");
            return None;
        };
        let stdin = secrets.stdin.take();
        keyring.daemons.push(secrets);
        // `--unlock` reads the login keyring's password until end of input and
        // creates that keyring, unlocked, as the default collection.
        stdin
            .expect("piped stdin")
            .write_all(b"kestrel-test")
            .expect("write the private keyring password");
        keyring.wait_for_default_collection();
        Some(keyring)
    }

    /// The private bus address to connect the code under test to.
    pub fn address(&self) -> &str {
        &self.address
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.directory.join("home"))
            .env("XDG_RUNTIME_DIR", self.directory.join("run"))
            .env("XDG_DATA_HOME", self.directory.join("data"))
            .env("XDG_CONFIG_HOME", self.directory.join("config"));
        command
    }

    fn wait_for_default_collection(&self) {
        let connection = zbus::blocking::connection::Builder::address(self.address.as_str())
            .and_then(|builder| builder.build())
            .expect("connect to the private bus");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let alias = zbus::blocking::Proxy::new(
                &connection,
                "org.freedesktop.secrets",
                "/org/freedesktop/secrets",
                "org.freedesktop.Secret.Service",
            )
            .and_then(|service| service.call::<_, _, OwnedObjectPath>("ReadAlias", &("default",)));
            if alias.is_ok_and(|path| path.as_str() != "/") {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the private keyring has a default collection"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for PrivateKeyring {
    fn drop(&mut self) {
        for daemon in self.daemons.iter_mut().rev() {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}
