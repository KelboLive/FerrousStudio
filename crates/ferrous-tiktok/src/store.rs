//! Where the Streamlabs token lives between sessions (the original wrote it to plaintext JSON).

use std::sync::Mutex;

#[cfg(feature = "keyring-store")]
use crate::error::Error;
use crate::error::Result;

/// Storage for the TikTok auth token.
pub trait TokenStore: Send + Sync {
    fn load(&self) -> Result<Option<String>>;
    fn save(&self, token: &str) -> Result<()>;
    fn clear(&self) -> Result<()>;
}

/// Token kept for the lifetime of the process only.
#[derive(Default)]
pub struct MemoryStore(Mutex<Option<String>>);

impl TokenStore for MemoryStore {
    fn load(&self) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, token: &str) -> Result<()> {
        *self.0.lock().unwrap() = Some(token.to_owned());
        Ok(())
    }
    fn clear(&self) -> Result<()> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

/// OS keychain (Windows Credential Manager / macOS Keychain / Secret Service).
#[cfg(feature = "keyring-store")]
pub struct KeyringStore {
    entry: keyring::Entry,
}

#[cfg(feature = "keyring-store")]
impl KeyringStore {
    /// Creates a keyring-backed token store for `service`/`account`.
    pub fn new(service: &str, account: &str) -> Result<Self> {
        Ok(Self {
            entry: keyring::Entry::new(service, account)
                .map_err(|e| Error::Store(e.to_string()))?,
        })
    }
}

#[cfg(feature = "keyring-store")]
impl TokenStore for KeyringStore {
    fn load(&self) -> Result<Option<String>> {
        match self.entry.get_password() {
            Ok(t) => Ok(Some(t)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Store(e.to_string())),
        }
    }
    fn save(&self, token: &str) -> Result<()> {
        self.entry
            .set_password(token)
            .map_err(|e| Error::Store(e.to_string()))
    }
    fn clear(&self) -> Result<()> {
        match self.entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::Store(e.to_string())),
        }
    }
}
