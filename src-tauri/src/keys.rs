//! The database key and the meetings' audio keys (docs/architecture.md, "Encryption at rest").

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Mutex;

use core_foundation::data::CFData;
use security_framework::item::{ItemAddOptions, ItemAddValue, ItemClass};
use security_framework::passwords::{self, PasswordOptions};

use crate::error::{Error, Result};
use crate::identity::Identity;
use crate::lock;
use crate::store::DatabaseFile;

/// 32 random bytes. It has no serialization and its `Debug` output hides the bytes, so a key cannot reach a
/// log, an event or the UI by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct DataKey([u8; 32]);

impl DataKey {
    pub fn generate() -> Result<DataKey> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes)
            .map_err(|e| Error::Key(format!("cannot generate a key: {e}")))?;
        Ok(DataKey(bytes))
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<DataKey> {
        bytes.try_into().ok().map(DataKey)
    }

    pub fn from_hex(hex: &str) -> Option<DataKey> {
        let digits = hex.as_bytes();
        if digits.len() != 64 {
            return None;
        }
        let nibble = |d: u8| char::from(d).to_digit(16);
        let mut bytes = [0; 32];
        for (byte, [high, low]) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
            *byte = (nibble(*high)? << 4 | nibble(*low)?) as u8;
        }
        Some(DataKey(bytes))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl fmt::Debug for DataKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DataKey(..)")
    }
}

/// Where the database key is kept. A store never replaces a key it holds.
pub trait KeyStore: Send + Sync {
    fn load(&self) -> Result<Option<DataKey>>;
    /// Adds the key, or returns `false` and changes nothing when the store already holds a key.
    fn add(&self, key: &DataKey) -> Result<bool>;
}

/// Creates a key only when no encrypted database exists, so a lost key never gets replaced by a new one that
/// cannot open the database. When another process adds its key first, that key wins.
pub fn database_key(keys: &dyn KeyStore, file: DatabaseFile) -> Result<DataKey> {
    if let Some(key) = keys.load()? {
        return Ok(key);
    }
    match file {
        DatabaseFile::Encrypted => Err(Error::Key(
            "the database is encrypted and no database key is stored".into(),
        )),
        DatabaseFile::Missing | DatabaseFile::Plain => {
            let key = DataKey::generate()?;
            if keys.add(&key)? {
                return Ok(key);
            }
            keys.load()?.ok_or_else(|| {
                Error::Key("the key store refused a new database key and holds none".into())
            })
        }
    }
}

/// A generic password in the login Keychain.
pub struct Keychain {
    service: String,
    account: String,
}

/// `errSecItemNotFound`.
const ITEM_NOT_FOUND: i32 = -25300;
/// `errSecDuplicateItem`.
const DUPLICATE_ITEM: i32 = -25299;

impl Keychain {
    /// The item of this app. The dev app has its own item, so it cannot read the key of the meetings of the user.
    pub fn of(identity: Identity) -> Keychain {
        Keychain {
            service: identity.bundle_id().into(),
            account: "database-key".into(),
        }
    }
}

impl KeyStore for Keychain {
    fn load(&self) -> Result<Option<DataKey>> {
        let options = PasswordOptions::new_generic_password(&self.service, &self.account);
        match passwords::generic_password(options) {
            Ok(bytes) => DataKey::from_bytes(&bytes).map(Some).ok_or_else(|| {
                Error::Key(format!(
                    "the Keychain item {} holds {} bytes, not 32",
                    self.service,
                    bytes.len()
                ))
            }),
            Err(e) if e.code() == ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(Error::Key(format!(
                "cannot read the Keychain item {}: {e}",
                self.service
            ))),
        }
    }

    /// `SecItemAdd` only: `passwords::set_generic_password` updates an item that exists.
    fn add(&self, key: &DataKey) -> Result<bool> {
        let mut options = ItemAddOptions::new(ItemAddValue::Data {
            class: ItemClass::generic_password(),
            data: CFData::from_buffer(key.as_bytes()),
        });
        options
            .set_service(&self.service)
            .set_account_name(&self.account);
        match options.add() {
            Ok(()) => Ok(true),
            Err(e) if e.code() == DUPLICATE_ITEM => Ok(false),
            Err(e) => Err(Error::Key(format!(
                "cannot add the Keychain item {}: {e}",
                self.service
            ))),
        }
    }
}

/// A key store for tests.
#[derive(Default)]
pub struct MemoryKeys(Mutex<Option<DataKey>>);

impl KeyStore for MemoryKeys {
    fn load(&self) -> Result<Option<DataKey>> {
        Ok(lock(&self.0).clone())
    }

    fn add(&self, key: &DataKey) -> Result<bool> {
        let mut stored = lock(&self.0);
        if stored.is_some() {
            return Ok(false);
        }
        *stored = Some(key.clone());
        Ok(true)
    }
}

/// The key as hex text in a file only its owner can read. Debug builds only.
pub struct KeyFile {
    path: PathBuf,
}

impl KeyFile {
    pub fn new(path: PathBuf) -> KeyFile {
        KeyFile { path }
    }
}

impl KeyStore for KeyFile {
    fn load(&self) -> Result<Option<DataKey>> {
        match fs::read(&self.path) {
            Ok(bytes) => std::str::from_utf8(&bytes)
                .ok()
                .and_then(|text| DataKey::from_hex(text.trim()))
                .map(Some)
                .ok_or_else(|| {
                    Error::Key(format!(
                        "{} does not hold a key of 64 hex digits",
                        self.path.display()
                    ))
                }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn add(&self, key: &DataKey) -> Result<bool> {
        let opened = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&self.path);
        let mut file = match opened {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        file.write_all(format!("{}\n", key.to_hex()).as_bytes())?;
        file.sync_all()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_key_never_prints_its_bytes_and_round_trips_through_hex() {
        let hex = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let key = DataKey::from_hex(hex).unwrap();
        assert_eq!(format!("{key:?}"), "DataKey(..)");
        assert_eq!(key.to_hex(), hex);
        assert_eq!(key.as_bytes()[..4], [0x00, 0x11, 0x22, 0x33]);
        assert_eq!(DataKey::from_hex(&hex.to_uppercase()), Some(key.clone()));
        assert_eq!(DataKey::from_bytes(key.as_bytes()), Some(key));
        assert_eq!(DataKey::from_hex(&hex[2..]), None);
        assert_eq!(DataKey::from_hex(&format!("+f{}", &hex[2..])), None);
        assert_eq!(DataKey::from_bytes(&[7; 31]), None);
    }

    #[test]
    fn two_generated_keys_differ() {
        assert_ne!(DataKey::generate().unwrap(), DataKey::generate().unwrap());
    }

    #[test]
    fn a_stored_database_key_is_used_as_it_is() {
        let key = DataKey::generate().unwrap();
        for file in [
            DatabaseFile::Missing,
            DatabaseFile::Plain,
            DatabaseFile::Encrypted,
        ] {
            let keys = MemoryKeys::default();
            keys.add(&key).unwrap();
            assert_eq!(database_key(&keys, file).unwrap(), key, "{file:?}");
        }
    }

    #[test]
    fn a_new_database_key_is_saved_only_while_no_encrypted_database_exists() {
        for file in [DatabaseFile::Missing, DatabaseFile::Plain] {
            let keys = MemoryKeys::default();
            let key = database_key(&keys, file).unwrap();
            assert_eq!(keys.load().unwrap(), Some(key), "{file:?}");
        }
        let keys = MemoryKeys::default();
        assert_eq!(
            database_key(&keys, DatabaseFile::Encrypted)
                .unwrap_err()
                .to_string(),
            "key: the database is encrypted and no database key is stored"
        );
        assert_eq!(keys.load().unwrap(), None);
    }

    /// Another process adds its key between this process's `load` and `add`.
    struct RacedKeys {
        stored: MemoryKeys,
        winner: DataKey,
    }

    impl KeyStore for RacedKeys {
        fn load(&self) -> Result<Option<DataKey>> {
            self.stored.load()
        }

        fn add(&self, key: &DataKey) -> Result<bool> {
            self.stored.add(&self.winner)?;
            self.stored.add(key)
        }
    }

    #[test]
    fn a_key_another_process_added_first_is_the_database_key() {
        for file in [DatabaseFile::Missing, DatabaseFile::Plain] {
            let winner = DataKey::generate().unwrap();
            let keys = RacedKeys {
                stored: MemoryKeys::default(),
                winner: winner.clone(),
            };
            assert_eq!(database_key(&keys, file).unwrap(), winner, "{file:?}");
            assert_eq!(keys.load().unwrap(), Some(winner), "{file:?}");
        }
    }

    /// Refuses every key and holds none.
    struct RefusingKeys;

    impl KeyStore for RefusingKeys {
        fn load(&self) -> Result<Option<DataKey>> {
            Ok(None)
        }

        fn add(&self, _: &DataKey) -> Result<bool> {
            Ok(false)
        }
    }

    #[test]
    fn a_store_that_refuses_a_new_key_and_holds_none_is_a_key_error() {
        assert_eq!(
            database_key(&RefusingKeys, DatabaseFile::Missing)
                .unwrap_err()
                .to_string(),
            "key: the key store refused a new database key and holds none"
        );
    }

    #[test]
    fn a_second_add_keeps_the_first_key() {
        let dir = tempfile::tempdir().unwrap();
        let stores: [(&str, Box<dyn KeyStore>); 2] = [
            ("memory", Box::new(MemoryKeys::default())),
            (
                "file",
                Box::new(KeyFile::new(dir.path().join("bircher.key"))),
            ),
        ];
        for (name, keys) in stores {
            let first = DataKey::generate().unwrap();
            assert!(keys.add(&first).unwrap(), "{name}");
            assert!(!keys.add(&DataKey::generate().unwrap()).unwrap(), "{name}");
            assert_eq!(keys.load().unwrap(), Some(first), "{name}");
        }
    }

    /// Deletes the test item when the test ends, also when an assertion fails.
    struct DeleteItem<'a>(&'a Keychain);

    impl Drop for DeleteItem<'_> {
        fn drop(&mut self) {
            let _ = passwords::delete_generic_password(&self.0.service, &self.0.account);
        }
    }

    /// Uses an item only this process creates: reading an item another binary created opens a password prompt.
    #[test]
    #[ignore = "writes a throwaway item to the login Keychain"]
    fn the_keychain_keeps_the_first_database_key_of_32_bytes() {
        let service = format!("app.bircher.notes.test-{}", std::process::id());
        let keychain = Keychain {
            service: service.clone(),
            account: "database-key".into(),
        };
        assert_eq!(keychain.load().unwrap(), None);
        let cleanup = DeleteItem(&keychain);

        let key = DataKey::generate().unwrap();
        assert!(keychain.add(&key).unwrap());
        assert!(!keychain.add(&DataKey::generate().unwrap()).unwrap());
        assert_eq!(keychain.load().unwrap(), Some(key));

        passwords::set_generic_password(&service, "database-key", &[7; 31]).unwrap();
        assert_eq!(
            keychain.load().unwrap_err().to_string(),
            format!("key: the Keychain item {service} holds 31 bytes, not 32")
        );

        drop(cleanup);
        assert_eq!(keychain.load().unwrap(), None);
    }

    #[test]
    fn a_key_file_keeps_the_key_readable_by_its_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.key");
        let file = KeyFile::new(path.clone());
        assert_eq!(file.load().unwrap(), None);

        let key = DataKey::generate().unwrap();
        file.add(&key).unwrap();
        assert_eq!(KeyFile::new(path.clone()).load().unwrap(), Some(key));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn a_key_file_with_other_content_is_a_key_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bircher.key");
        let expected = format!(
            "key: {} does not hold a key of 64 hex digits",
            path.display()
        );
        for content in [&b"not a key\n"[..], &[0xff; 64]] {
            fs::write(&path, content).unwrap();
            assert_eq!(
                KeyFile::new(path.clone()).load().unwrap_err().to_string(),
                expected
            );
        }
    }
}
