//! The one crate that talks to the OS secret store (macOS Keychain, Windows Credential Manager,
//! Secret Service), used by the desktop, `rustgis-cli --use-saved-secrets` and Python's
//! `use_saved_secrets`.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::sync::{Arc, OnceLock};

use rustgis_data::secrets::{SERVICE, Secret, SecretError, SecretStore, check_account};

/// The OS credential store, opened on the first call: constructing this hook never touches
/// D-Bus or triggers a prompt. Callers such as Assistant key migration use a worker thread.
#[derive(Default)]
pub struct Keychain {
    store: OnceLock<Result<Arc<keyring_core::CredentialStore>, String>>,
}

#[cfg(target_os = "macos")]
fn open() -> Result<Arc<keyring_core::CredentialStore>, String> {
    let store: Arc<keyring_core::CredentialStore> = apple_native_keyring_store::keychain::Store::new().map_err(|e| e.to_string())?;
    Ok(store)
}

#[cfg(windows)]
fn open() -> Result<Arc<keyring_core::CredentialStore>, String> {
    let store: Arc<keyring_core::CredentialStore> = windows_native_keyring_store::Store::new().map_err(|e| e.to_string())?;
    Ok(store)
}

#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly"))]
fn open() -> Result<Arc<keyring_core::CredentialStore>, String> {
    let store: Arc<keyring_core::CredentialStore> = zbus_secret_service_keyring_store::Store::new().map_err(|e| e.to_string())?;
    Ok(store)
}

#[cfg(not(any(
    target_os = "macos",
    windows,
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
)))]
fn open() -> Result<Arc<keyring_core::CredentialStore>, String> {
    Err("no system keychain on this platform".into())
}

/// Keeps a credential on this computer instead of the default roaming `Enterprise` persistence.
#[cfg(windows)]
fn build(store: &keyring_core::CredentialStore, account: &str) -> keyring_core::Result<keyring_core::Entry> {
    store.build(SERVICE, account, Some(&std::collections::HashMap::from([("persistence", "Local")])))
}

#[cfg(not(windows))]
fn build(store: &keyring_core::CredentialStore, account: &str) -> keyring_core::Result<keyring_core::Entry> {
    store.build(SERVICE, account, None)
}

impl Keychain {
    fn entry(&self, account: &str) -> Result<keyring_core::Entry, SecretError> {
        check_account(account)?;
        match self.store.get_or_init(open) {
            Ok(store) => build(&**store, account).map_err(map_error),
            Err(why) => Err(SecretError::Unavailable(why.clone())),
        }
    }
}

/// Never formats a payload that holds a secret's bytes. `NoEntry` is for the callers to handle.
fn map_error(e: keyring_core::Error) -> SecretError {
    use keyring_core::Error;
    match e {
        Error::NoStorageAccess(_) => SecretError::Denied,
        Error::NoDefaultStore => SecretError::Unavailable("no credential store".into()),
        Error::PlatformFailure(err) => SecretError::Failed(err.to_string()),
        Error::BadEncoding(_) | Error::BadDataFormat(..) => SecretError::Failed("the stored value isn't text".into()),
        e => SecretError::Failed(e.to_string()),
    }
}

/// The OS store belongs to the user, not a particular RustGIS settings directory. Keep the
/// empty lock file in place: unlinking it could let another process lock a different file.
/// `None` means locking is unavailable. Ordinary saves and deletes still work as before,
/// but creating a login conditionally requires a held lock. Contention refuses all three.
fn connection_lock(home: &std::path::Path) -> Result<Option<std::fs::File>, SecretError> {
    let path = home.join(".rustgis-connections.lock");
    let file = match rustgis_data::io::open_lock_file(&path, true, 0o600) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Err(busy()),
        Err(_) => return Ok(None),
    };
    // Another writer may be waiting for an OS prompt. Never wait for it on the UI thread.
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(busy()),
        Err(std::fs::TryLockError::Error(_)) => Ok(None),
    }
}

fn busy() -> SecretError {
    SecretError::Failed("another copy of RustGIS is updating a connection login".into())
}

fn writer(account: &str) -> Result<Option<std::fs::File>, SecretError> {
    check_account(account)?;
    if !account.starts_with("connection/") {
        return Ok(None);
    }
    let Some(home) = std::env::home_dir().filter(|p| p.is_absolute()) else { return Ok(None) };
    connection_lock(&home)
}

/// Hold the same writer through lookup, ownership check and save. No replacement predicate
/// means a move: it requires both coordination and a vacant account, even for the same owner.
fn write_connection(
    held: Option<std::fs::File>,
    value: &Secret,
    replace: Option<&dyn Fn(&Secret) -> bool>,
    entry: impl FnOnce() -> Result<keyring_core::Entry, SecretError>,
) -> Result<bool, SecretError> {
    if held.is_none() && replace.is_none() {
        return Ok(false);
    }
    let entry = entry()?;
    match entry.get_password() {
        Ok(previous) => {
            if !replace.is_some_and(|accepts| accepts(&Secret::new(previous))) {
                return Ok(false);
            }
        }
        Err(keyring_core::Error::NoEntry) => {}
        Err(e) => return Err(map_error(e)),
    }
    entry.set_password(value.expose()).map_err(map_error)?;
    Ok(true)
}

impl SecretStore for Keychain {
    fn load(&self, account: &str) -> Result<Option<Secret>, SecretError> {
        match self.entry(account)?.get_password() {
            Ok(value) => Ok(Some(Secret::new(value))),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => Err(map_error(e)),
        }
    }

    fn save(&self, account: &str, value: &Secret) -> Result<(), SecretError> {
        let _held = writer(account)?;
        self.entry(account)?.set_password(value.expose()).map_err(map_error)
    }

    fn remember_connection(&self, account: &str, value: &Secret, replace: &dyn Fn(&Secret) -> bool) -> Result<bool, SecretError> {
        write_connection(writer(account)?, value, Some(replace), || self.entry(account))
    }

    fn save_new_connection(&self, account: &str, value: &Secret) -> Result<bool, SecretError> {
        write_connection(writer(account)?, value, None, || self.entry(account))
    }

    fn delete(&self, account: &str) -> Result<(), SecretError> {
        let _held = writer(account)?;
        match self.entry(account)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(e) => Err(map_error(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unusable_lock_file_is_not_contention_or_permission_to_create_conditionally() {
        let home = std::env::temp_dir().join(format!("rustgis-unlockable757-{}", std::process::id()));
        let path = home.join(".rustgis-connections.lock");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&path).unwrap();
        let lock = connection_lock(&home);
        std::fs::remove_dir(path).unwrap();
        std::fs::remove_dir(home).unwrap();
        assert!(lock.unwrap().is_none());
    }

    #[test]
    fn remember_holds_the_writer_while_checking_ownership_but_only_moves_require_it() {
        let home = std::env::temp_dir().join(format!("rustgis-remember6223-{}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        let store: Arc<keyring_core::CredentialStore> = keyring_core::mock::Store::new().unwrap();
        let entry = || keyring_core::Entry::new_in_store(&store, SERVICE, "connection/synthetic6223").map_err(map_error);
        let first = Secret::new("RGSYNTH_first6223");
        let next = Secret::new("RGSYNTH_next6223");
        let path = home.join(".rustgis-connections.lock");
        std::fs::create_dir(&path).unwrap();
        assert!(!write_connection(connection_lock(&home).unwrap(), &first, None, entry).unwrap());
        assert!(write_connection(connection_lock(&home).unwrap(), &first, Some(&|_| false), entry).unwrap());
        assert!(!write_connection(connection_lock(&home).unwrap(), &next, Some(&|_| false), entry).unwrap());
        std::fs::remove_dir(&path).unwrap();

        let replace = |previous: &Secret| {
            assert_eq!(connection_lock(&home).unwrap_err(), busy());
            previous == &first
        };
        assert!(write_connection(connection_lock(&home).unwrap(), &next, Some(&replace), entry).unwrap());
        assert!(!write_connection(connection_lock(&home).unwrap(), &first, None, entry).unwrap());
        assert_eq!(entry().unwrap().get_password().unwrap(), next.expose());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(home).unwrap();
    }

    #[test]
    fn competing_connection_writer_cannot_enter_until_the_other_process_exits_the_lock() {
        const CHILD: &str = "RUSTGIS_TEST_CONNECTION_LOCK_757";
        if let Some(home) = std::env::var_os(CHILD) {
            assert_eq!(connection_lock(std::path::Path::new(&home)).unwrap_err(), busy());
            return;
        }
        let home = std::env::temp_dir().join(format!("rustgis-lock757-{}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        let held = connection_lock(&home).unwrap().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::competing_connection_writer_cannot_enter_until_the_other_process_exits_the_lock"])
            .env(CHILD, &home)
            .env("RUSTGIS_CONFIG_DIR", home.join("other-profile"))
            .output()
            .unwrap();
        drop(held);
        drop(connection_lock(&home).unwrap().unwrap());
        std::fs::remove_file(home.join(".rustgis-connections.lock")).unwrap();
        std::fs::remove_dir(home).unwrap();
        assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"), "{output:?}");
    }

    #[test]
    fn errors_never_show_the_secret() {
        let e = keyring_core::Error::BadEncoding(b"hunter2".to_vec());
        let mapped = map_error(e);
        assert!(!mapped.to_string().contains("hunter2"));
        assert!(!format!("{mapped:?}").contains("hunter2"));
        let denied = map_error(keyring_core::Error::NoStorageAccess("locked".into()));
        assert_eq!(denied, SecretError::Denied);
    }

    #[test]
    fn bad_accounts_never_reach_the_store() {
        assert_eq!(Keychain::default().load("bad"), Err(SecretError::InvalidAccount("bad".into())));
    }

    #[test]
    #[ignore = "needs the system keychain; run with --ignored"]
    fn keychain_round_trip() {
        let keychain = Keychain::default();
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let account = &format!("test/keychain-{}-{stamp}", std::process::id());
        assert_eq!(keychain.load(account).unwrap(), None);
        struct Cleanup<'a>(&'a Keychain, &'a str);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                if self.0.delete(self.1).is_err() {
                    eprintln!("Could not clean up RustGIS fixture {}", self.1);
                }
            }
        }
        let _cleanup = Cleanup(&keychain, account);
        let first = Secret::new("synthetic-Å-東京");
        keychain.save(account, &first).unwrap();
        assert_eq!(Keychain::default().load(account).unwrap(), Some(first));
        #[cfg(windows)]
        {
            // Read the stored attribute, not the modifier passed to build().
            let attributes = Keychain::default().entry(account).unwrap().get_attributes().unwrap();
            assert_eq!(attributes["persistence"], "Local");
            // The Windows store library caps UTF-16 at 2560 bytes. Refusing a larger replacement
            // must leave the previous credential usable.
            let full = Secret::new("x".repeat(1280));
            keychain.save(account, &full).unwrap();
            assert!(keychain.save(account, &Secret::new("x".repeat(1281))).is_err());
            assert_eq!(keychain.load(account).unwrap(), Some(full));
        }
        let second = Secret::new("synthetic-replacement");
        keychain.save(account, &second).unwrap();
        assert_eq!(keychain.load(account).unwrap(), Some(second));
        keychain.delete(account).unwrap();
        assert_eq!(keychain.load(account).unwrap(), None);
        keychain.delete(account).unwrap();
    }
}
