//! Encryption-key sources for the clipboard pin store.
//!
//! Native builds keep the key as a Secret Service item in the default
//! collection, found by `application` and `purpose` attributes; the service is
//! asked to unlock or create nothing, and a missing or locked keyring is a
//! typed state the caller turns into a memory-only fallback with a remedy.
//! Sandboxed builds derive a key per file salt from the Secret portal's
//! per-application secret instead, because the sandbox has no keyring access.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hkdf::Hkdf;
use sha2::Sha256;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zeroize::Zeroizing;

use crate::capture::portal::{Response as PortalResponse, send_request};
use crate::capture::portal::{request_path, token_suffix};
use crate::pin_store::{PIN_SALT_BYTES, PinFileFormat};
use crate::portal_identity::{PORTAL_BUS, PORTAL_PATH};

pub const PIN_KEY_BYTES: usize = 32;
/// Secret Service attribute naming this application's items.
pub const KEY_ATTRIBUTE_APPLICATION: &str = kestrel_core::APPLICATION_ID;
/// Secret Service attribute naming what the item is for.
pub const KEY_ATTRIBUTE_PURPOSE: &str = "clipboard-store";
/// HKDF info label binding the derived key to this purpose.
const PIN_KEY_INFO: &[u8] = b"kestrel clipboard pins v2";
/// A portal secret is a few dozen bytes; anything larger is not one.
const MAX_SECRET_BYTES: usize = 1024;
/// An opaque backend token is short; anything larger is not one.
const MAX_PORTAL_TOKEN_BYTES: u64 = 4096;
const SECRET_TIMEOUT: Duration = Duration::from_secs(30);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

const SERVICE: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE_INTERFACE: &str = "org.freedesktop.Secret.Service";
const COLLECTION_INTERFACE: &str = "org.freedesktop.Secret.Collection";
const ITEM_INTERFACE: &str = "org.freedesktop.Secret.Item";
const SESSION_INTERFACE: &str = "org.freedesktop.Secret.Session";
const PROMPT_INTERFACE: &str = "org.freedesktop.Secret.Prompt";
const SESSION_ALGORITHM: &str = "plain";
const DEFAULT_ALIAS: &str = "default";
const ITEM_LABEL: &str = "Kestrel clipboard pin key";
const CONTENT_TYPE: &str = "application/octet-stream";
const PROMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Why a key operation could not be completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinKeyError {
    /// No Secret Service is available on the session bus.
    Unavailable,
    /// The keyring or its default collection is locked.
    Locked,
    /// The Secret portal request was cancelled by the user.
    Cancelled,
    /// The service is reachable but refused the request.
    Failed,
}

impl fmt::Display for PinKeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "no Secret Service keyring is available",
            Self::Locked => "the Secret Service keyring is locked",
            Self::Cancelled => "the Secret portal request was cancelled",
            Self::Failed => "the Secret Service refused the request",
        })
    }
}

impl std::error::Error for PinKeyError {}

/// A 256-bit key; its bytes never appear in `Debug` output.
#[derive(Clone)]
pub struct PinKey(Zeroizing<[u8; PIN_KEY_BYTES]>);

impl PinKey {
    /// Copies `bytes` when they are exactly [`PIN_KEY_BYTES`] long.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut key = [0u8; PIN_KEY_BYTES];
        if bytes.len() != PIN_KEY_BYTES {
            return None;
        }
        key.copy_from_slice(bytes);
        Some(Self(Zeroizing::new(key)))
    }

    /// Draws a fresh key from the operating system's random source.
    pub fn generate() -> Result<Self, PinKeyError> {
        let mut key = [0u8; PIN_KEY_BYTES];
        getrandom::fill(&mut key).map_err(|_| PinKeyError::Failed)?;
        Ok(Self(Zeroizing::new(key)))
    }

    pub fn expose(&self) -> &[u8] {
        &self.0[..]
    }
}

impl fmt::Debug for PinKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PinKey(..)")
    }
}

/// Derives a pin key from a source secret and a file salt with HKDF-SHA-256.
///
/// The secret is the portal's per-application secret in a sandbox. The label
/// keeps the output bound to this purpose, so the same secret derives other
/// keys for other uses.
pub fn derive_key(secret: &[u8], salt: &[u8; PIN_SALT_BYTES]) -> Result<PinKey, PinKeyError> {
    let hkdf = Hkdf::<Sha256>::new(Some(salt), secret);
    let mut key = Zeroizing::new([0u8; PIN_KEY_BYTES]);
    hkdf.expand(PIN_KEY_INFO, &mut key[..])
        .map_err(|_| PinKeyError::Failed)?;
    PinKey::from_bytes(&key[..]).ok_or(PinKeyError::Failed)
}

/// Key storage the clipboard persistence layer depends on.
///
/// A store that derives its key from a per-file salt reports the salted file
/// format; a store that keeps one key reports the native format.
pub trait PinKeyStore: Send + Sync {
    /// The file format keys from this store belong to.
    fn format(&self) -> PinFileFormat;

    /// The key for an existing file with `salt`, or `None` when no key
    /// exists yet.
    fn key_for(&self, salt: Option<&[u8; PIN_SALT_BYTES]>) -> Result<Option<PinKey>, PinKeyError>;

    /// A key for a new file and, in the salted format, its fresh header salt.
    fn new_file_key(&self) -> Result<(PinKey, Option<[u8; PIN_SALT_BYTES]>), PinKeyError>;

    /// Whether [`Self::delete`] can remove the store's key material.
    fn key_deletable(&self) -> bool;

    /// Removes the key material; `Ok(false)` when nothing was removed.
    fn delete(&self) -> Result<bool, PinKeyError>;
}

/// The desktop Secret Service, reached through the session bus.
pub struct SecretServiceKeyStore {
    connection: zbus::blocking::Connection,
}

impl SecretServiceKeyStore {
    /// Connects on the session bus and confirms the service and a session are
    /// usable.
    pub fn connect() -> Result<Self, PinKeyError> {
        let connection =
            zbus::blocking::Connection::session().map_err(|_| PinKeyError::Unavailable)?;
        Self::with_connection(connection)
    }

    /// [`Self::connect`] on the bus at `address` instead of the session bus.
    pub fn connect_to(address: &str) -> Result<Self, PinKeyError> {
        let connection = zbus::blocking::connection::Builder::address(address)
            .and_then(|builder| builder.build())
            .map_err(|_| PinKeyError::Unavailable)?;
        Self::with_connection(connection)
    }

    fn with_connection(connection: zbus::blocking::Connection) -> Result<Self, PinKeyError> {
        let store = Self { connection };
        if !store.service_available()? {
            return Err(PinKeyError::Unavailable);
        }
        store.with_session(|_| Ok(()))?;
        Ok(store)
    }

    fn service_available(&self) -> Result<bool, PinKeyError> {
        let dbus = zbus::blocking::fdo::DBusProxy::new(&self.connection)
            .map_err(|_| PinKeyError::Unavailable)?;
        let name = zbus::names::BusName::try_from(SERVICE).map_err(|_| PinKeyError::Unavailable)?;
        if dbus
            .name_has_owner(name)
            .map_err(|_| PinKeyError::Unavailable)?
        {
            return Ok(true);
        }
        dbus.list_activatable_names()
            .map(|names| names.iter().any(|name| name.as_str() == SERVICE))
            .map_err(|_| PinKeyError::Unavailable)
    }

    fn service(&self) -> Result<zbus::blocking::Proxy<'_>, PinKeyError> {
        zbus::blocking::Proxy::new(&self.connection, SERVICE, SERVICE_PATH, SERVICE_INTERFACE)
            .map_err(classify)
    }

    /// Runs `action` under a plain session and closes it afterwards.
    fn with_session<T>(
        &self,
        action: impl FnOnce(&OwnedObjectPath) -> Result<T, PinKeyError>,
    ) -> Result<T, PinKeyError> {
        let service = self.service()?;
        let (_output, session): (OwnedValue, OwnedObjectPath) = service
            .call("OpenSession", &(SESSION_ALGORITHM, Value::new("")))
            .map_err(classify)?;
        if session.as_str() == "/" {
            return Err(PinKeyError::Unavailable);
        }
        let result = action(&session);
        if let Ok(proxy) = zbus::blocking::Proxy::new(
            &self.connection,
            SERVICE,
            session.as_str(),
            SESSION_INTERFACE,
        ) {
            let _ = proxy.call::<_, _, ()>("Close", &());
        }
        result
    }

    fn search(&self) -> Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>), PinKeyError> {
        let service = self.service()?;
        service
            .call("SearchItems", &(attributes(),))
            .map_err(classify)
    }

    fn default_collection(&self) -> Result<OwnedObjectPath, PinKeyError> {
        let service = self.service()?;
        let path: OwnedObjectPath = service
            .call("ReadAlias", &(DEFAULT_ALIAS,))
            .map_err(classify)?;
        if path.as_str() == "/" {
            return Err(PinKeyError::Unavailable);
        }
        Ok(path)
    }

    /// Completes a prompt the service returned, waiting for its signal.
    fn confirm_prompt(&self, prompt: &OwnedObjectPath) -> Result<(), PinKeyError> {
        if prompt.as_str() == "/" {
            return Ok(());
        }
        // The signal iterator blocks; wait from a bounded side thread so a
        // prompt nobody answers cannot strand the caller.
        let connection = self.connection.clone();
        let prompt = prompt.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("kestrel-secret-prompt".to_owned())
            .spawn(move || {
                let result = (|| {
                    let proxy = zbus::blocking::Proxy::new(
                        &connection,
                        SERVICE,
                        prompt.as_str(),
                        PROMPT_INTERFACE,
                    )
                    .map_err(classify)?;
                    let mut completed = proxy.receive_signal("Completed").map_err(classify)?;
                    proxy.call::<_, _, ()>("Prompt", &("",)).map_err(classify)?;
                    let message = completed.next().ok_or(PinKeyError::Failed)?;
                    let (dismissed, _result): (bool, OwnedValue) = message
                        .body()
                        .deserialize()
                        .map_err(|_| PinKeyError::Failed)?;
                    if dismissed {
                        return Err(PinKeyError::Locked);
                    }
                    Ok(())
                })();
                let _ = sender.send(result);
            })
            .map_err(|_| PinKeyError::Failed)?;
        match receiver.recv_timeout(PROMPT_TIMEOUT) {
            Ok(result) => result,
            Err(_) => Err(PinKeyError::Failed),
        }
    }
}

impl SecretServiceKeyStore {
    fn stored_key(&self) -> Result<Option<PinKey>, PinKeyError> {
        let (unlocked, locked) = self.search()?;
        if unlocked.is_empty() {
            return if locked.is_empty() {
                Ok(None)
            } else {
                Err(PinKeyError::Locked)
            };
        }
        self.with_session(|session| {
            for path in &unlocked {
                let item = zbus::blocking::Proxy::new(
                    &self.connection,
                    SERVICE,
                    path.as_str(),
                    ITEM_INTERFACE,
                )
                .map_err(classify)?;
                let secret: (OwnedObjectPath, Vec<u8>, Vec<u8>, String) = item
                    .call("GetSecret", &(session.clone(),))
                    .map_err(classify)?;
                let (secret_session, _parameters, value, _content_type) = secret;
                // A plain session returns the bytes as stored; another session
                // means the service transformed them and they are unusable.
                if &secret_session != session {
                    continue;
                }
                if let Some(key) = PinKey::from_bytes(&value) {
                    return Ok(Some(key));
                }
            }
            Ok(None)
        })
    }

    fn generate_key(&self) -> Result<PinKey, PinKeyError> {
        let key = PinKey::generate()?;
        let collection_path = self.default_collection()?;
        self.with_session(|session| {
            let collection = zbus::blocking::Proxy::new(
                &self.connection,
                SERVICE,
                collection_path.as_str(),
                COLLECTION_INTERFACE,
            )
            .map_err(classify)?;
            let mut properties: HashMap<String, Value<'_>> = HashMap::new();
            properties.insert(
                "org.freedesktop.Secret.Item.Label".to_owned(),
                Value::new(ITEM_LABEL),
            );
            properties.insert(
                "org.freedesktop.Secret.Item.Attributes".to_owned(),
                Value::new(attributes()),
            );
            let secret = (
                session.clone(),
                Vec::<u8>::new(),
                key.expose().to_vec(),
                CONTENT_TYPE,
            );
            let (item, prompt): (OwnedObjectPath, OwnedObjectPath) = collection
                .call("CreateItem", &(properties, secret, true))
                .map_err(classify)?;
            self.confirm_prompt(&prompt)?;
            if item.as_str() == "/" {
                return Err(PinKeyError::Failed);
            }
            Ok(key)
        })
    }

    fn remove_key(&self) -> Result<bool, PinKeyError> {
        let (unlocked, locked) = self.search()?;
        if unlocked.is_empty() {
            return if locked.is_empty() {
                Ok(false)
            } else {
                Err(PinKeyError::Locked)
            };
        }
        let mut deleted = false;
        for path in &unlocked {
            let item = zbus::blocking::Proxy::new(
                &self.connection,
                SERVICE,
                path.as_str(),
                ITEM_INTERFACE,
            )
            .map_err(classify)?;
            let prompt: OwnedObjectPath = item.call("Delete", &()).map_err(classify)?;
            self.confirm_prompt(&prompt)?;
            deleted = true;
        }
        // A wipe must remove every matching item, not only the first.
        let (remaining, locked) = self.search()?;
        if !remaining.is_empty() {
            return Err(PinKeyError::Failed);
        }
        if !locked.is_empty() {
            return Err(PinKeyError::Locked);
        }
        Ok(deleted)
    }
}

impl PinKeyStore for SecretServiceKeyStore {
    fn format(&self) -> PinFileFormat {
        PinFileFormat::Native
    }

    fn key_for(&self, _salt: Option<&[u8; PIN_SALT_BYTES]>) -> Result<Option<PinKey>, PinKeyError> {
        self.stored_key()
    }

    fn new_file_key(&self) -> Result<(PinKey, Option<[u8; PIN_SALT_BYTES]>), PinKeyError> {
        let key = match self.stored_key()? {
            Some(key) => key,
            None => self.generate_key()?,
        };
        Ok((key, None))
    }

    fn key_deletable(&self) -> bool {
        true
    }

    fn delete(&self) -> Result<bool, PinKeyError> {
        self.remove_key()
    }
}

const SECRET_INTERFACE: &str = "org.freedesktop.portal.Secret";

/// Whether the session exports the Secret portal.
///
/// Reads only the interface's `version` property; it never asks for the
/// secret, so the probe is safe before saved pins are turned on.
pub fn secret_portal_available() -> bool {
    let Ok(connection) = zbus::blocking::connection::Builder::session()
        .and_then(|builder| builder.method_timeout(PROBE_TIMEOUT).build())
    else {
        return false;
    };
    secret_portal_available_on(&connection)
}

fn secret_portal_available_on(connection: &zbus::blocking::Connection) -> bool {
    crate::capture::portal::portal_property(connection, SECRET_INTERFACE, "version").is_some()
}

/// The Secret portal's per-application secret, reached through the session bus.
///
/// The portal secret is stable for the life of the installation and cannot be
/// deleted or replaced by the application. Deriving a key per file salt is
/// what lets Delete and Reset discard the only copy of the salt.
pub struct SecretPortalKeyStore {
    /// The private bus address in tests; `None` is the session bus.
    address: Option<String>,
    /// The opaque backend token file beside the saved pins.
    token_path: PathBuf,
    secret: Mutex<Option<Zeroizing<Vec<u8>>>>,
}

impl SecretPortalKeyStore {
    /// Connects on the session bus and confirms the Secret portal is present.
    pub fn connect(token_path: PathBuf) -> Result<Self, PinKeyError> {
        Self::with_address(None, token_path)
    }

    /// [`Self::connect`] on the bus at `address` instead of the session bus.
    pub fn connect_to(address: &str, token_path: PathBuf) -> Result<Self, PinKeyError> {
        Self::with_address(Some(address.to_owned()), token_path)
    }

    fn with_address(address: Option<String>, token_path: PathBuf) -> Result<Self, PinKeyError> {
        let connection = Self::bus(address.as_deref()).map_err(|_| PinKeyError::Unavailable)?;
        if !secret_portal_available_on(&connection) {
            return Err(PinKeyError::Unavailable);
        }
        Ok(Self {
            address,
            token_path,
            secret: Mutex::new(None),
        })
    }

    fn bus(address: Option<&str>) -> zbus::Result<zbus::blocking::Connection> {
        match address {
            Some(address) => zbus::blocking::connection::Builder::address(address)
                .and_then(|builder| builder.build()),
            None => zbus::blocking::Connection::session(),
        }
    }

    fn derive(&self, salt: &[u8; PIN_SALT_BYTES]) -> Result<PinKey, PinKeyError> {
        let mut secret = self.secret.lock().map_err(|_| PinKeyError::Failed)?;
        if secret.is_none() {
            *secret = Some(self.retrieve_secret()?);
        }
        let secret = secret.as_ref().ok_or(PinKeyError::Failed)?;
        derive_key(secret, salt)
    }

    fn retrieve_secret(&self) -> Result<Zeroizing<Vec<u8>>, PinKeyError> {
        // A fresh connection per attempt: a timed-out request closes its own
        // connection, and the store retries after the pin retry interval.
        let connection =
            Self::bus(self.address.as_deref()).map_err(|_| PinKeyError::Unavailable)?;
        let (mut reader, writer) = std::io::pipe().map_err(|_| PinKeyError::Failed)?;
        let sender = connection
            .unique_name()
            .ok_or(PinKeyError::Unavailable)?
            .to_string();
        let handle_token = format!("kestrel_pin_secret_{}", token_suffix());
        let request = request_path(&sender, &handle_token);
        let mut options: HashMap<String, OwnedValue> = HashMap::from([(
            "handle_token".to_owned(),
            OwnedValue::from(zbus::zvariant::Str::from(handle_token.as_str())),
        )]);
        if let Some(token) = read_portal_token(&self.token_path) {
            options.insert(
                "token".to_owned(),
                OwnedValue::from(zbus::zvariant::Str::from(token.as_str())),
            );
        }
        let deadline = Instant::now() + SECRET_TIMEOUT;
        let fd = zbus::zvariant::OwnedFd::from(std::os::fd::OwnedFd::from(writer));
        let call_connection = connection.clone();
        let response = send_request(
            &connection,
            &request,
            deadline,
            discard_secret_response,
            move || {
                let portal = zbus::blocking::Proxy::new(
                    &call_connection,
                    PORTAL_BUS,
                    PORTAL_PATH,
                    SECRET_INTERFACE,
                )?;
                portal.call("RetrieveSecret", &(fd, options))
            },
        );
        let (code, results) = response.map_err(|_| PinKeyError::Unavailable)?;
        match code {
            0 => {}
            1 => return Err(PinKeyError::Cancelled),
            _ => return Err(PinKeyError::Unavailable),
        }
        let secret = read_secret(&mut reader, deadline).map_err(|_| PinKeyError::Unavailable)?;
        if let Some(token) = results
            .get("token")
            .and_then(|value| String::try_from(value.clone()).ok())
        {
            let token = Zeroizing::new(token);
            if token.is_empty()
                || token.len() as u64 > MAX_PORTAL_TOKEN_BYTES
                || token.contains('\0')
            {
                return Err(PinKeyError::Failed);
            }
            if read_portal_token(&self.token_path)
                .as_ref()
                .map(|stored| stored.as_str())
                != Some(token.as_str())
            {
                write_portal_token(&self.token_path, &token)?;
            }
        }
        Ok(secret)
    }
}

impl PinKeyStore for SecretPortalKeyStore {
    fn format(&self) -> PinFileFormat {
        PinFileFormat::Salted
    }

    fn key_for(&self, salt: Option<&[u8; PIN_SALT_BYTES]>) -> Result<Option<PinKey>, PinKeyError> {
        let salt = salt.ok_or(PinKeyError::Failed)?;
        self.derive(salt).map(Some)
    }

    fn new_file_key(&self) -> Result<(PinKey, Option<[u8; PIN_SALT_BYTES]>), PinKeyError> {
        let mut salt = [0u8; PIN_SALT_BYTES];
        getrandom::fill(&mut salt).map_err(|_| PinKeyError::Failed)?;
        let key = self.derive(&salt)?;
        Ok((key, Some(salt)))
    }

    fn key_deletable(&self) -> bool {
        false
    }

    fn delete(&self) -> Result<bool, PinKeyError> {
        // The token belongs to the installation's secret, not to one pins
        // file. Delete and Reset must keep it: a token-dependent backend could
        // issue a different secret without it, which would make every saved
        // file unreadable, and losing the secret is worse than keeping a token.
        Ok(false)
    }
}

/// Reads the backend's opaque token; missing or unreadable means first run.
fn read_portal_token(path: &Path) -> Option<Zeroizing<String>> {
    let metadata = fs::metadata(path).ok()?;
    if metadata.len() > MAX_PORTAL_TOKEN_BYTES {
        return None;
    }
    let bytes = Zeroizing::new(fs::read(path).ok()?);
    let token = std::str::from_utf8(&bytes).ok()?;
    if token.is_empty() || token.contains('\0') {
        return None;
    }
    Some(Zeroizing::new(token.to_owned()))
}

fn write_portal_token(path: &Path, token: &str) -> Result<(), PinKeyError> {
    crate::pin_store::write_private_atomic(path, token.as_bytes()).map_err(|_| PinKeyError::Failed)
}

fn discard_secret_response(_: PortalResponse) {}

/// Reads the secret the portal wrote to the pipe, bounded by size and time.
fn read_secret(
    reader: &mut std::io::PipeReader,
    deadline: Instant,
) -> Result<Zeroizing<Vec<u8>>, PinKeyError> {
    let fd = reader.as_raw_fd();
    let mut secret = Zeroizing::new(Vec::with_capacity(MAX_SECRET_BYTES));
    let mut buffer = Zeroizing::new([0u8; 256]);
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(PinKeyError::Failed);
        }
        let millis = (deadline - now).as_millis().min(i32::MAX as u128) as i32;
        let mut descriptor = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: the array holds one valid descriptor that outlives the call.
        let ready = unsafe { libc::poll(&mut descriptor, 1, millis) };
        if ready == 0 {
            return Err(PinKeyError::Failed);
        }
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(PinKeyError::Failed);
        }
        let read = reader
            .read(&mut buffer[..])
            .map_err(|_| PinKeyError::Failed)?;
        if read == 0 {
            break;
        }
        if secret.len() + read > MAX_SECRET_BYTES {
            return Err(PinKeyError::Failed);
        }
        secret.extend_from_slice(&buffer[..read]);
        buffer.fill(0);
    }
    if secret.is_empty() {
        return Err(PinKeyError::Failed);
    }
    Ok(secret)
}

fn attributes() -> HashMap<String, String> {
    HashMap::from([
        (
            "application".to_owned(),
            KEY_ATTRIBUTE_APPLICATION.to_owned(),
        ),
        ("purpose".to_owned(), KEY_ATTRIBUTE_PURPOSE.to_owned()),
    ])
}

fn classify(error: zbus::Error) -> PinKeyError {
    match error {
        zbus::Error::MethodError(name, _, _) => match name.as_str() {
            "org.freedesktop.Secret.Error.IsLocked" => PinKeyError::Locked,
            "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner" => PinKeyError::Unavailable,
            _ => PinKeyError::Failed,
        },
        zbus::Error::InputOutput(_) => PinKeyError::Unavailable,
        _ => PinKeyError::Failed,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use zbus::zvariant::{OwnedObjectPath, OwnedValue};

    use super::{PIN_KEY_BYTES, PinKey, PinKeyError};

    const REQUEST_INTERFACE: &str = "org.freedesktop.portal.Request";
    const RESPONSE_MEMBER: &str = "Response";

    #[test]
    fn keys_require_the_exact_length_and_never_debug_their_bytes() {
        assert!(PinKey::from_bytes(&[1u8; PIN_KEY_BYTES - 1]).is_none());
        assert!(PinKey::from_bytes(&[1u8; PIN_KEY_BYTES + 1]).is_none());
        let key = PinKey::from_bytes(&[7u8; PIN_KEY_BYTES]).expect("exact length");
        assert_eq!(key.expose(), &[7u8; PIN_KEY_BYTES]);
        assert_eq!(format!("{key:?}"), "PinKey(..)");
        assert_eq!(format!("{:?}", PinKeyError::Unavailable), "Unavailable");
    }

    #[test]
    fn generated_keys_differ() {
        let first = PinKey::generate().expect("operating-system randomness");
        let second = PinKey::generate().expect("operating-system randomness");
        assert_ne!(first.expose(), second.expose());
    }

    #[test]
    fn real_secret_service_round_trip() {
        use super::{PinKeyStore, SecretServiceKeyStore};

        let Some(keyring) = crate::test_support::PrivateKeyring::start() else {
            return;
        };
        let store = match SecretServiceKeyStore::connect_to(keyring.address()) {
            Ok(store) => store,
            Err(error) => panic!("connect failed: {error:?}"),
        };
        assert!(
            matches!(store.key_for(None), Ok(None)),
            "a fresh keyring holds no key"
        );
        let created = match store.new_file_key().map(|(key, _)| key) {
            Ok(key) => key,
            Err(error) => panic!("create failed: {error:?}"),
        };
        let second = match SecretServiceKeyStore::connect_to(keyring.address()) {
            Ok(store) => store,
            Err(error) => panic!("second connect failed: {error:?}"),
        };
        let loaded = match second.key_for(None) {
            Ok(Some(key)) => key,
            Ok(None) => panic!("the created item was not found"),
            Err(error) => panic!("get failed: {error:?}"),
        };
        assert_eq!(created.expose(), loaded.expose());
        add_duplicate_item(&store);
        assert_eq!(second.delete(), Ok(true));
        assert!(
            second.key_for(None).expect("get after delete").is_none(),
            "every matching item is deleted"
        );
    }

    /// Creates a second item with the same attributes, as the earlier bug did.
    fn add_duplicate_item(store: &super::SecretServiceKeyStore) {
        use std::collections::HashMap;

        use zbus::zvariant::{OwnedObjectPath, Value};

        let collection_path = store
            .default_collection()
            .expect("default collection exists");
        let key = PinKey::generate().expect("operating-system randomness");
        store
            .with_session(|session| -> Result<(), PinKeyError> {
                let collection = zbus::blocking::Proxy::new(
                    &store.connection,
                    super::SERVICE,
                    collection_path.as_str(),
                    super::COLLECTION_INTERFACE,
                )
                .map_err(super::classify)?;
                let mut properties: HashMap<String, Value<'_>> = HashMap::new();
                properties.insert(
                    "org.freedesktop.Secret.Item.Label".to_owned(),
                    Value::new("Kestrel clipboard pin key duplicate"),
                );
                properties.insert(
                    "org.freedesktop.Secret.Item.Attributes".to_owned(),
                    Value::new(super::attributes()),
                );
                let secret = (
                    session.clone(),
                    Vec::<u8>::new(),
                    key.expose().to_vec(),
                    super::CONTENT_TYPE,
                );
                let (item, prompt): (OwnedObjectPath, OwnedObjectPath) = collection
                    .call("CreateItem", &(properties, secret, false))
                    .map_err(super::classify)?;
                store.confirm_prompt(&prompt)?;
                assert_ne!(item.as_str(), "/");
                Ok(())
            })
            .expect("duplicate item created");
    }

    #[test]
    fn a_portal_object_without_the_secret_interface_does_not_offer_the_capability() {
        let without_secret = CountingSecretService::default();
        let Some(bus) = crate::test_bus::PrivateBus::start(super::PORTAL_BUS, move |builder| {
            builder.serve_at(super::PORTAL_PATH, without_secret)
        }) else {
            return;
        };
        let connection = zbus::blocking::connection::Builder::address(bus.address.as_str())
            .and_then(|builder| builder.build())
            .expect("connect to the private bus");
        assert!(!super::secret_portal_available_on(&connection));
        let token_path = tempfile::TempDir::new()
            .expect("temporary directory")
            .path()
            .join("clipboard-pins.portal-token");
        assert!(
            super::SecretPortalKeyStore::connect_to(bus.address.as_str(), token_path).is_err(),
            "the capability probe gates the portal key store"
        );
    }

    #[test]
    fn derived_keys_bind_the_secret_and_salt() {
        let salt = [1u8; super::PIN_SALT_BYTES];
        let other_salt = [2u8; super::PIN_SALT_BYTES];
        let first = super::derive_key(b"portal secret", &salt).expect("derive");
        let same = super::derive_key(b"portal secret", &salt).expect("derive");
        let other_document = super::derive_key(b"portal secret", &other_salt).expect("derive");
        let other_secret = super::derive_key(b"another secret", &salt).expect("derive");
        assert_eq!(first.expose(), same.expose());
        assert_ne!(first.expose(), other_document.expose());
        assert_ne!(first.expose(), other_secret.expose());
        assert_eq!(first.expose().len(), PIN_KEY_BYTES);
    }

    #[test]
    fn the_pipe_reader_enforces_its_size_cap_and_deadline() {
        use std::time::{Duration, Instant};

        let (mut reader, mut writer) = std::io::pipe().expect("pipe");
        writer.write_all(b"the secret").expect("write");
        drop(writer);
        let secret = super::read_secret(&mut reader, Instant::now() + Duration::from_secs(1))
            .expect("reads until the writer closes");
        assert_eq!(&secret[..], b"the secret");

        let (mut reader, mut writer) = std::io::pipe().expect("pipe");
        writer
            .write_all(&vec![0u8; super::MAX_SECRET_BYTES + 1])
            .expect("write");
        drop(writer);
        assert!(
            super::read_secret(&mut reader, Instant::now() + Duration::from_secs(1)).is_err(),
            "a secret over the cap is refused"
        );

        let (mut reader, writer) = std::io::pipe().expect("pipe");
        let started = Instant::now();
        assert!(
            super::read_secret(&mut reader, Instant::now() + Duration::from_millis(50)).is_err(),
            "no secret before the deadline is an error"
        );
        assert!(started.elapsed() >= Duration::from_millis(40));
        drop(writer);

        let (mut reader, writer) = std::io::pipe().expect("pipe");
        drop(writer);
        assert!(
            super::read_secret(&mut reader, Instant::now() + Duration::from_secs(1)).is_err(),
            "an empty secret is refused"
        );
    }

    #[derive(Clone)]
    struct FakeSecretPortal {
        secret: Vec<u8>,
        /// When set, the backend wants this token back and answers with
        /// `other_secret` when it is missing.
        token: Option<String>,
        other_secret: Vec<u8>,
        response_code: u32,
        issued: Arc<AtomicBool>,
        retrievals: Arc<AtomicUsize>,
    }

    #[zbus::interface(name = "org.freedesktop.portal.Secret")]
    impl FakeSecretPortal {
        #[zbus(property, name = "version")]
        fn version(&self) -> u32 {
            1
        }

        async fn retrieve_secret(
            &self,
            fd: zbus::zvariant::OwnedFd,
            options: HashMap<String, OwnedValue>,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(connection)] connection: &zbus::Connection,
        ) -> zbus::fdo::Result<OwnedObjectPath> {
            let token: String = options
                .get("handle_token")
                .ok_or_else(|| zbus::fdo::Error::Failed("missing handle token".into()))?
                .clone()
                .try_into()
                .map_err(|error: zbus::zvariant::Error| {
                    zbus::fdo::Error::Failed(error.to_string())
                })?;
            let sender = header
                .sender()
                .ok_or_else(|| zbus::fdo::Error::Failed("missing sender".into()))?;
            let path = super::request_path(sender.as_str(), &token);
            let request = OwnedObjectPath::try_from(path.as_str())
                .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
            let supplied = options
                .get("token")
                .and_then(|value| String::try_from(value.clone()).ok());
            let (secret, response_token) = if self.response_code == 0 {
                match &self.token {
                    Some(required) => {
                        let first = !self.issued.swap(true, Ordering::SeqCst);
                        if first || supplied.as_deref() == Some(required.as_str()) {
                            (&self.secret, Some(required.as_str()))
                        } else {
                            (&self.other_secret, Some(required.as_str()))
                        }
                    }
                    None => (&self.secret, None),
                }
            } else {
                (&self.other_secret, None)
            };
            if self.response_code == 0 {
                let fd: std::os::fd::OwnedFd = fd.into();
                let mut file = std::fs::File::from(fd);
                file.write_all(secret)
                    .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
            }
            self.retrievals.fetch_add(1, Ordering::Relaxed);
            let mut results = HashMap::<String, OwnedValue>::new();
            if let Some(token) = response_token {
                results.insert(
                    "token".to_owned(),
                    OwnedValue::from(zbus::zvariant::Str::from(token)),
                );
            }
            zbus::object_server::SignalEmitter::new(connection, path)
                .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?
                .emit(
                    REQUEST_INTERFACE,
                    RESPONSE_MEMBER,
                    &(self.response_code, results),
                )
                .await
                .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
            Ok(request)
        }
    }

    #[derive(Clone, Default)]
    struct CountingSecretService {
        calls: Arc<AtomicUsize>,
    }

    #[zbus::interface(name = "org.freedesktop.Secret.Service")]
    impl CountingSecretService {
        fn open_session(
            &self,
            _algorithm: String,
            _input: OwnedValue,
        ) -> zbus::fdo::Result<(OwnedValue, OwnedObjectPath)> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Err(zbus::fdo::Error::Failed(
                "the fake Secret Service is not used".into(),
            ))
        }
    }

    fn fake_portal_bus(
        secret: &[u8],
    ) -> Option<(
        crate::test_bus::PrivateBus,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
    )> {
        fake_portal_bus_with(secret, None, b"unused", 0)
    }

    fn fake_portal_bus_with(
        secret: &[u8],
        token: Option<&str>,
        other_secret: &[u8],
        response_code: u32,
    ) -> Option<(
        crate::test_bus::PrivateBus,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
    )> {
        let retrievals = Arc::new(AtomicUsize::new(0));
        let secret_service_calls = Arc::new(AtomicUsize::new(0));
        let portal = FakeSecretPortal {
            secret: secret.to_vec(),
            token: token.map(str::to_owned),
            other_secret: other_secret.to_vec(),
            response_code,
            issued: Arc::new(AtomicBool::new(false)),
            retrievals: Arc::clone(&retrievals),
        };
        let secrets = CountingSecretService {
            calls: Arc::clone(&secret_service_calls),
        };
        let bus = crate::test_bus::PrivateBus::start(super::PORTAL_BUS, move |builder| {
            builder
                .name(super::SERVICE)?
                .serve_at(super::PORTAL_PATH, portal)?
                .serve_at("/org/freedesktop/secrets", secrets)
        })?;
        Some((bus, retrievals, secret_service_calls))
    }

    #[test]
    fn the_portal_derives_fresh_keys_without_touching_the_secret_service() {
        use super::{PinKeyStore, SecretPortalKeyStore, SecretServiceKeyStore};

        let Some((bus, retrievals, secret_service_calls)) = fake_portal_bus(b"fixed portal secret")
        else {
            return;
        };
        let directory = tempfile::TempDir::new().expect("temporary directory");
        let token_path = directory.path().join("clipboard-pins.portal-token");
        let store = SecretPortalKeyStore::connect_to(bus.address.as_str(), token_path.clone())
            .expect("portal connects");
        assert_eq!(store.format(), super::PinFileFormat::Salted);

        let (first, first_salt) = store.new_file_key().expect("first key");
        let first_salt = first_salt.expect("the portal format is salted");
        let (second, second_salt) = store.new_file_key().expect("second key");
        let second_salt = second_salt.expect("the portal format is salted");
        assert_ne!(first_salt, second_salt, "each new file gets a fresh salt");
        assert_ne!(
            first.expose(),
            second.expose(),
            "each salt derives a new key"
        );
        assert_eq!(
            store
                .key_for(Some(&first_salt))
                .expect("reopen")
                .expect("the fixed secret derives the same key")
                .expose(),
            first.expose()
        );
        assert!(
            !store.key_deletable(),
            "the portal secret cannot be deleted"
        );
        assert_eq!(store.delete(), Ok(false));
        assert!(
            !token_path.exists(),
            "a backend with no token leaves no token file"
        );
        assert_eq!(
            secret_service_calls.load(Ordering::Relaxed),
            0,
            "the portal path never opens the Secret Service"
        );
        assert_eq!(
            retrievals.load(Ordering::Relaxed),
            1,
            "the secret is retrieved once and cached"
        );

        // The same fake service does count when the native path asks for it.
        let _ = SecretServiceKeyStore::connect_to(bus.address.as_str());
        assert!(secret_service_calls.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn a_portal_without_a_token_works_without_a_token_file() {
        use super::{PinKeyStore, SecretPortalKeyStore};

        let Some((bus, _retrievals, _calls)) = fake_portal_bus(b"fixed portal secret") else {
            return;
        };
        let directory = tempfile::TempDir::new().expect("temporary directory");
        let token_path = directory.path().join("clipboard-pins.portal-token");
        let store = SecretPortalKeyStore::connect_to(bus.address.as_str(), token_path.clone())
            .expect("portal connects");
        let (key, salt) = store.new_file_key().expect("key");
        assert!(salt.is_some());
        assert_eq!(key.expose().len(), PIN_KEY_BYTES);
        assert!(
            !token_path.exists(),
            "a backend that never returns a token stores none"
        );
    }

    #[test]
    fn a_stored_token_survives_a_restart_and_keeps_the_same_secret() {
        use std::os::unix::fs::PermissionsExt;

        use super::{PinKeyStore, SecretPortalKeyStore};
        use crate::pin_store::{self, SavedPin};

        let directory = tempfile::TempDir::new().expect("temporary directory");
        let token_path = directory.path().join("clipboard-pins.portal-token");
        let pins_path = directory.path().join(pin_store::PIN_FILE_NAME);
        let Some((bus, retrievals, _calls)) = fake_portal_bus_with(
            b"base portal secret",
            Some("opaque-backend-token"),
            b"other secret",
            0,
        ) else {
            return;
        };

        let first = SecretPortalKeyStore::connect_to(bus.address.as_str(), token_path.clone())
            .expect("portal connects");
        let (key, salt) = first.new_file_key().expect("key");
        let salt = salt.expect("the portal format is salted");
        pin_store::write_pins(
            &pins_path,
            &key,
            Some(salt),
            &[SavedPin::new("survives a restart", 1_700_000_000)],
        )
        .expect("encrypted write");
        assert_eq!(
            std::fs::read_to_string(&token_path).expect("the token file is written"),
            "opaque-backend-token"
        );
        assert_eq!(
            std::fs::metadata(&token_path)
                .expect("token metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600,
            "the token file is private"
        );
        drop(first);

        // A new store starts with an empty in-memory cache, as after a restart.
        let second = SecretPortalKeyStore::connect_to(bus.address.as_str(), token_path.clone())
            .expect("portal reconnects");
        let key = second
            .key_for(Some(&salt))
            .expect("the stored token derives the key")
            .expect("the portal always has a key");
        let pins = pin_store::open_pins(&pins_path)
            .expect("the file opens")
            .expect("the file exists")
            .decrypt(&key)
            .expect("the earlier pins still decrypt");
        assert_eq!(pins[0].text(), "survives a restart");
        assert_eq!(
            retrievals.load(Ordering::Relaxed),
            2,
            "the secret is retrieved once per store"
        );
        assert!(token_path.exists(), "reading never removes the token");

        // Without the stored token the same backend answers with another
        // secret, so the earlier pins would not decrypt.
        let other_tokens = directory.path().join("unused.portal-token");
        let without = SecretPortalKeyStore::connect_to(bus.address.as_str(), other_tokens)
            .expect("portal connects");
        let wrong = without
            .key_for(Some(&salt))
            .expect("key")
            .expect("the portal always has a key");
        assert!(
            pin_store::open_pins(&pins_path)
                .expect("the file opens")
                .expect("the file exists")
                .decrypt(&wrong)
                .is_err(),
            "a different secret cannot open the earlier file"
        );
    }

    #[test]
    fn a_newer_response_replaces_the_stored_token() {
        use super::{PinKeyStore, SecretPortalKeyStore};

        let directory = tempfile::TempDir::new().expect("temporary directory");
        let token_path = directory.path().join("clipboard-pins.portal-token");
        std::fs::write(&token_path, b"stale-token").expect("stale token");
        let Some((bus, _retrievals, _calls)) = fake_portal_bus_with(
            b"base portal secret",
            Some("current-token"),
            b"other secret",
            0,
        ) else {
            return;
        };
        let store = SecretPortalKeyStore::connect_to(bus.address.as_str(), token_path.clone())
            .expect("portal connects");
        store.new_file_key().expect("first retrieval");
        assert_eq!(
            std::fs::read_to_string(&token_path).expect("the token file"),
            "current-token",
            "a newer response replaces the stored token"
        );
    }

    #[test]
    fn a_cancelled_portal_response_is_a_terminal_typed_error() {
        use super::{PinKeyError, PinKeyStore, SecretPortalKeyStore};

        let directory = tempfile::TempDir::new().expect("temporary directory");
        let token_path = directory.path().join("clipboard-pins.portal-token");
        let Some((bus, _retrievals, _calls)) = fake_portal_bus_with(b"secret", None, b"unused", 1)
        else {
            return;
        };
        let store = SecretPortalKeyStore::connect_to(bus.address.as_str(), token_path)
            .expect("portal connects");
        assert_eq!(store.new_file_key().err(), Some(PinKeyError::Cancelled));
    }

    #[test]
    fn other_portal_response_codes_are_unavailable() {
        use super::{PinKeyError, PinKeyStore, SecretPortalKeyStore};

        let directory = tempfile::TempDir::new().expect("temporary directory");
        let token_path = directory.path().join("clipboard-pins.portal-token");
        let Some((bus, _retrievals, _calls)) = fake_portal_bus_with(b"secret", None, b"unused", 2)
        else {
            return;
        };
        let store = SecretPortalKeyStore::connect_to(bus.address.as_str(), token_path)
            .expect("portal connects");
        assert_eq!(store.new_file_key().err(), Some(PinKeyError::Unavailable));
    }

    #[test]
    fn an_unusable_response_token_is_rejected_before_it_is_stored() {
        use super::{MAX_PORTAL_TOKEN_BYTES, PinKeyError, PinKeyStore, SecretPortalKeyStore};

        for token in ["", &"x".repeat(MAX_PORTAL_TOKEN_BYTES as usize + 1)] {
            let directory = tempfile::TempDir::new().expect("temporary directory");
            let token_path = directory.path().join("clipboard-pins.portal-token");
            let Some((bus, _retrievals, _calls)) =
                fake_portal_bus_with(b"secret", Some(token), b"other secret", 0)
            else {
                return;
            };
            let store = SecretPortalKeyStore::connect_to(bus.address.as_str(), token_path.clone())
                .expect("portal connects");
            assert_eq!(
                store.new_file_key().err(),
                Some(PinKeyError::Failed),
                "an empty or overlong token is rejected"
            );
            assert!(!token_path.exists(), "an unusable token is never written");
        }
    }
}
