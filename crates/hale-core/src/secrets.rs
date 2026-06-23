//! The recovery key: one random key that opens every managed backup made by this install.
//! It is kept in the system keychain, never in the database, logs, or reports.
use crate::error::{Error, Result};
use std::sync::Mutex;

pub trait SecretStore: Send + Sync {
    fn get(&self) -> Result<Option<String>>;
    fn set(&self, key: &str) -> Result<()>;
}

pub struct Keychain {
    pub service: String,
}
impl Keychain {
    fn entry(&self) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, "recovery-key").map_err(oops)
    }
    /// Only the self-test removes a key, and only the one it made.
    pub fn forget(&self) -> Result<()> {
        self.entry()?.delete_credential().map_err(oops)
    }
}
fn oops(e: keyring::Error) -> Error {
    Error::failed(format!("The system keychain did not allow access to the recovery key ({e})."))
}
impl SecretStore for Keychain {
    fn get(&self) -> Result<Option<String>> {
        match self.entry()?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(oops(e)),
        }
    }
    fn set(&self, key: &str) -> Result<()> {
        self.entry()?.set_password(key).map_err(oops)
    }
}

/// Keeps the key only while the program runs. Used by tests.
#[derive(Default)]
pub struct InMemory(Mutex<Option<String>>);
impl SecretStore for InMemory {
    fn get(&self) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn set(&self, key: &str) -> Result<()> {
        *self.0.lock().unwrap() = Some(key.into());
        Ok(())
    }
}

/// 200 random bits in groups that can be written down: no I, L, O, or U.
pub fn generate() -> String {
    const ABC: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let bytes = crate::util::random_bytes::<40>();
    bytes.chunks(5).map(|c| c.iter().map(|b| ABC[(b & 31) as usize] as char).collect::<String>()).collect::<Vec<_>>().join("-")
}

/// Accepts a key typed by hand: any case, spaces, or commonly confused letters.
pub fn normalise(typed: &str) -> String {
    let s: String = typed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    s.as_bytes().chunks(5).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("-")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys_survive_being_typed() {
        let k = generate();
        assert_eq!(k.len(), 47);
        assert_ne!(k, generate());
        assert_eq!(normalise(&k.to_lowercase().replace('-', " ")), k);
        assert_eq!(normalise(&k.replace('0', "o").replace('1', "l")), k);
    }
}
