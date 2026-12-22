//! What the helper keeps between runs, in a folder only its owner can read: which Heimdall it is
//! paired with, and its private key. On a Mac the key is in the Keychain instead.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use heimdall_helper_protocol::{Keys, PublicKey};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// Another folder than the usual one. The key is then a file in it on a Mac too.
pub const FOLDER_VAR: &str = "HEIMDALL_HELPER_DIR";
const PAIRING: &str = "pairing.json";
const KEY: &str = "key";

/// The Heimdall this helper is paired with.
#[derive(Clone)]
pub struct Pairing {
    pub helper_id: String,
    pub api_key: PublicKey,
    pub keys: Keys,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    helper_id: String,
    api_key: String,
}

#[derive(Debug, Clone)]
pub struct State {
    folder: PathBuf,
    keychain: bool,
}

/// Held while this process does something only one may do at a time.
#[derive(Debug)]
pub struct Lock(#[allow(dead_code)] File);

impl State {
    /// The folder of `HEIMDALL_HELPER_DIR`, or the usual one of this system.
    pub fn open() -> Result<Self> {
        if let Some(folder) = std::env::var_os(FOLDER_VAR).filter(|v| !v.is_empty()) {
            return Self::at(folder.into());
        }
        let home = std::env::home_dir().context("this account has no home folder")?;
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
        let mac = cfg!(target_os = "macos");
        let parent = match config {
            _ if mac => home.join("Library/Application Support"),
            Some(config) => config,
            None => home.join(".config"),
        };
        Ok(Self { keychain: mac, ..Self::at(parent.join("heimdall-helper"))? })
    }

    /// `folder`, made when it isn't there, with the key in a file.
    pub fn at(folder: PathBuf) -> Result<Self> {
        let named = || format!("can't use {}", folder.display());
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder).with_context(named)?;
        let found = fs::metadata(&folder).with_context(named)?;
        ensure!(found.uid() == rustix::process::geteuid().as_raw(), "{} isn't yours", folder.display());
        ensure!(
            found.permissions().mode() & 0o077 == 0,
            "others can open {}; run: chmod 700 '{0}'",
            folder.display()
        );
        Ok(Self { folder, keychain: false })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Takes the lock `name`, or says that another helper has it.
    pub fn lock(&self, name: &str) -> Result<Lock> {
        let path = self.folder.join(format!("{name}.lock"));
        let file = OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(&path)?;
        match file.try_lock() {
            Ok(()) => Ok(Lock(file)),
            Err(TryLockError::WouldBlock) => bail!("heimdall-helper {name} is already running"),
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    /// `None` when this helper isn't paired.
    pub fn pairing(&self) -> Result<Option<Pairing>> {
        let Some(text) = self.read(PAIRING)? else { return Ok(None) };
        let stored: Stored = serde_json::from_str(&text).context("pairing.json can't be read")?;
        let key = if self.keychain { keychain::get(&stored.helper_id)? } else { self.read(KEY)? };
        let key =
            key.context("this helper's key is gone; run `heimdall-helper disconnect` and pair again")?;
        Ok(Some(Pairing {
            api_key: PublicKey::from_text(&stored.api_key)?,
            keys: Keys::from_secret_text(&key)?,
            helper_id: stored.helper_id,
        }))
    }

    pub fn save(&self, pairing: &Pairing) -> Result<()> {
        let key = pairing.keys.to_secret_text();
        if self.keychain {
            keychain::set(&pairing.helper_id, &key)?;
        } else {
            self.write(KEY, key.as_bytes())?;
        }
        let stored = Stored { helper_id: pairing.helper_id.clone(), api_key: pairing.api_key.to_text() };
        // Last: a pairing without a key would be one that can't be used.
        self.write(PAIRING, serde_json::to_string(&stored)?.as_bytes())
    }

    /// Forgets the pairing and the key. Also works when either is damaged or missing.
    pub fn forget(&self) -> Result<()> {
        let stored = self.read(PAIRING).ok().flatten();
        if self.keychain
            && let Some(stored) = stored.and_then(|text| serde_json::from_str::<Stored>(&text).ok())
        {
            keychain::delete(&stored.helper_id)?;
        }
        for name in [KEY, PAIRING] {
            match fs::remove_file(self.folder.join(name)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }

    fn read(&self, name: &str) -> Result<Option<Zeroizing<String>>> {
        match fs::read_to_string(self.folder.join(name)) {
            Ok(text) => Ok(Some(Zeroizing::new(text))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("can't read {name}")),
        }
    }

    /// Writes a file only its owner can read, whole or not at all.
    fn write(&self, name: &str, content: &[u8]) -> Result<()> {
        // `tempfile` makes it with mode 0600.
        let mut file = tempfile::NamedTempFile::new_in(&self.folder)?;
        file.write_all(content)?;
        file.as_file().sync_all()?;
        file.persist(self.folder.join(name))?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod keychain {
    use anyhow::{Context, Result};
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    use zeroize::Zeroizing;

    const SERVICE: &str = "Heimdall helper";
    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    pub fn get(account: &str) -> Result<Option<Zeroizing<String>>> {
        match get_generic_password(SERVICE, account) {
            Ok(bytes) => Ok(Some(Zeroizing::new(String::from_utf8(bytes)?))),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(e).context("the Keychain didn't give the helper's key"),
        }
    }

    pub fn set(account: &str, key: &str) -> Result<()> {
        set_generic_password(SERVICE, account, key.as_bytes())
            .context("the Keychain didn't take the helper's key")
    }

    pub fn delete(account: &str) -> Result<()> {
        match delete_generic_password(SERVICE, account) {
            Err(e) if e.code() != NOT_FOUND => Err(e).context("the Keychain didn't delete the helper's key"),
            _ => Ok(()),
        }
    }
}

/// Never reached: `State::keychain` is only true on a Mac.
#[cfg(not(target_os = "macos"))]
mod keychain {
    use anyhow::{Result, bail};
    use zeroize::Zeroizing;

    pub fn get(_: &str) -> Result<Option<Zeroizing<String>>> {
        bail!("no Keychain")
    }

    pub fn set(_: &str, _: &str) -> Result<()> {
        bail!("no Keychain")
    }

    pub fn delete(_: &str) -> Result<()> {
        bail!("no Keychain")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairing() -> Pairing {
        Pairing {
            helper_id: "01H".into(),
            api_key: Keys::generate().unwrap().public(),
            keys: Keys::generate().unwrap(),
        }
    }

    #[test]
    fn a_pairing_is_kept_for_its_owner_only_and_forgotten_whole() {
        let folder = tempfile::tempdir().unwrap();
        let state = State::at(folder.path().join("new/helper")).unwrap();
        assert!(state.pairing().unwrap().is_none());
        let saved = pairing();
        state.save(&saved).unwrap();
        let read = state.pairing().unwrap().unwrap();
        assert_eq!((read.helper_id, read.api_key), (saved.helper_id, saved.api_key));
        assert_eq!(*read.keys.to_secret_text(), *saved.keys.to_secret_text());
        for name in [KEY, PAIRING] {
            assert_eq!(fs::metadata(state.folder.join(name)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        state.forget().unwrap();
        state.forget().unwrap();
        assert!(state.pairing().unwrap().is_none());
        assert_eq!(fs::read_dir(&state.folder).unwrap().count(), 0);
    }

    #[test]
    fn a_folder_others_can_open_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(State::at(folder.path().into()).unwrap_err().to_string().contains("chmod 700"));
    }

    #[test]
    fn a_missing_key_is_said_and_can_be_forgotten() {
        let folder = tempfile::tempdir().unwrap();
        let state = State::at(folder.path().join("h")).unwrap();
        state.save(&pairing()).unwrap();
        fs::remove_file(state.folder.join(KEY)).unwrap();
        assert!(state.pairing().is_err());
        state.forget().unwrap();
        assert!(state.pairing().unwrap().is_none());
    }

    #[test]
    fn a_lock_is_held_once() {
        let folder = tempfile::tempdir().unwrap();
        let state = State::at(folder.path().join("h")).unwrap();
        let held = state.lock("run").unwrap();
        assert!(state.lock("run").unwrap_err().to_string().contains("already running"));
        state.lock("test").unwrap();
        drop(held);
        state.lock("run").unwrap();
    }
}
