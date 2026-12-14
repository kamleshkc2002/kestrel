//! Helpers for tests that need a tool or service the machine may lack.

use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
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

/// Attempts at a fresh private directory before giving up.
const PRIVATE_ROOT_ATTEMPTS: usize = 100;

/// Creates the first of `candidates` under `base` that does not exist yet, as
/// a new directory only this user can enter. Each attempt is one `mkdir`, so
/// an existing directory, file, or symlink of that name is never reused, and
/// the caller owns exactly what was created.
fn create_private_root(
    base: &Path,
    candidates: impl IntoIterator<Item = String>,
) -> io::Result<PathBuf> {
    for name in candidates.into_iter().take(PRIVATE_ROOT_ATTEMPTS) {
        let root = base.join(name);
        match std::fs::DirBuilder::new().mode(0o700).create(&root) {
            Ok(()) => return Ok(root),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "every candidate private directory already exists",
    ))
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
    /// its newly created directory and each daemon from the moment it spawns,
    /// so a start that fails part-way stops them and removes only that
    /// directory.
    pub fn start() -> Option<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let process = std::process::id();
        let directory = create_private_root(
            &std::env::temp_dir(),
            std::iter::repeat_with(|| {
                let serial = NEXT.fetch_add(1, Ordering::Relaxed);
                format!("kestrel-keyring-{process}-{serial}")
            }),
        )
        .expect("create the private keyring directory");
        let mut keyring = Self {
            address: String::new(),
            directory,
            daemons: Vec::new(),
        };
        for name in ["home", "run", "data", "config"] {
            std::fs::DirBuilder::new()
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
        // A loaded machine (the full suite builds and runs many binaries at
        // once) can delay the daemon well past a few seconds; a broken daemon
        // still fails within this bound.
        //
        // `--session` loads the installed service files, including one that
        // starts a second, locked gnome-keyring-daemon for
        // `org.freedesktop.secrets`. Polling without auto-start keeps the bus
        // from launching it before our unlocked daemon owns the name.
        let started = Instant::now();
        let deadline = started + Duration::from_secs(30);
        loop {
            let alias = zbus::blocking::Proxy::new(
                &connection,
                "org.freedesktop.secrets",
                "/org/freedesktop/secrets",
                "org.freedesktop.Secret.Service",
            )
            .and_then(|service| {
                service.call_with_flags::<_, _, OwnedObjectPath>(
                    "ReadAlias",
                    zbus::proxy::MethodFlags::NoAutoStart.into(),
                    &("default",),
                )
            });
            if alias.is_ok_and(|path| path.is_some_and(|path| path.as_str() != "/")) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the private keyring created no default collection within {:?}",
                started.elapsed()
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

#[cfg(test)]
mod tests {
    use super::create_private_root;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_private_root_never_reuses_or_removes_an_existing_path() {
        let base = tempfile::TempDir::new().expect("temporary directory");
        let outside = tempfile::TempDir::new().expect("temporary directory");
        std::fs::create_dir(base.path().join("taken")).expect("existing directory");
        std::fs::write(base.path().join("taken/kept"), b"data").expect("existing file");
        std::os::unix::fs::symlink(outside.path(), base.path().join("linked"))
            .expect("existing symlink");

        let root =
            create_private_root(base.path(), ["taken", "linked", "fresh"].map(str::to_owned))
                .expect("the first free name is created");

        assert_eq!(root, base.path().join("fresh"));
        assert_eq!(
            std::fs::metadata(&root)
                .expect("created")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::read(base.path().join("taken/kept")).expect("untouched"),
            b"data"
        );
        assert!(
            std::fs::symlink_metadata(base.path().join("linked"))
                .expect("untouched")
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            create_private_root(base.path(), ["taken", "linked"].map(str::to_owned))
                .expect_err("no free name")
                .kind(),
            std::io::ErrorKind::AlreadyExists
        );
    }
}
