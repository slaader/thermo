//! `PrivateFiles` from `Sources/ThermoApp/Sharing.swift`: the private sharing directory with
//! `config.json`, `accounts.json` (+ `accounts.lock`) and the TLS identity folder.
//!
//! Default roots: Windows `%APPDATA%\Thermo\Sharing`, Linux `$XDG_CONFIG_HOME/thermo/Sharing`
//! (`~/.config/thermo/Sharing`), macOS `~/Library/Application Support/Thermo/Sharing` (the Mac app's
//! own directory: only for tests against copies). On Unix the directory is 0700 and files 0600; on
//! Windows `%APPDATA%` is already private to the user, an explicit ACL is a TODO for the installer.

use crate::accounts::{new_record, random_bytes};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use thermo_wire::{AccountFile, ShareConfig, WireError};

/// Largest file `boundedRead` accepts (64 KiB).
pub const MAX_FILE: usize = 65_536;

/// Error of a private-file operation.
#[derive(Debug)]
pub enum FileError {
    Io(io::Error),
    Wire(WireError),
    Json(serde_json::Error),
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FileError::Io(e) => write!(f, "{e}"),
            FileError::Wire(e) => write!(f, "{e}"),
            FileError::Json(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for FileError {}
impl From<io::Error> for FileError {
    fn from(e: io::Error) -> Self {
        FileError::Io(e)
    }
}
impl From<WireError> for FileError {
    fn from(e: WireError) -> Self {
        FileError::Wire(e)
    }
}
impl From<serde_json::Error> for FileError {
    fn from(e: serde_json::Error) -> Self {
        FileError::Json(e)
    }
}

/// The platform's default private sharing directory.
pub fn default_root() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Thermo").join("Sharing"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support/Thermo/Sharing"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("thermo").join("Sharing"))
    }
}

/// `WidgetFiles.boundedRead`: at most 64 KiB, larger files are `Oversized`.
pub fn bounded_read(path: &Path) -> Result<Vec<u8>, FileError> {
    let mut f = File::open(path)?;
    let mut data = Vec::new();
    Read::take(&mut f, MAX_FILE as u64 + 1).read_to_end(&mut data)?;
    if data.len() > MAX_FILE {
        return Err(WireError::Oversized.into());
    }
    Ok(data)
}

/// Writes atomically (temp file + rename) with owner-only permissions.
pub fn write_private(path: &Path, data: &[u8]) -> Result<(), FileError> {
    let dir = path.parent().ok_or_else(|| io::Error::other("no parent"))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp = dir.join(format!(".{name}.{}.tmp", crate::accounts::new_uuid()));
    let result = (|| {
        let mut f = private_options().open(&temp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temp, path)?;
        set_private(path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(Into::into)
}

fn private_options() -> OpenOptions {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    o
}

fn set_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    let _ = path;
    Ok(())
}

/// One private sharing directory.
#[derive(Debug, Clone)]
pub struct PrivateDir {
    pub root: PathBuf,
}

impl PrivateDir {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        PrivateDir { root: root.into() }
    }

    /// Creates the directory (0700 on Unix).
    pub fn prepare(&self) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.root, fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.json")
    }
    pub fn accounts_path(&self) -> PathBuf {
        self.root.join("accounts.json")
    }
    /// `identity-v4` (key.pem + cert.der).
    pub fn identity_dir(&self) -> PathBuf {
        self.root.join("identity-v4")
    }
    /// Minute files live next to the sharing directory (`…/Thermo/History`).
    pub fn history_dir(&self) -> PathBuf {
        self.root.parent().unwrap_or(&self.root).join("History")
    }

    /// `PrivateFiles.load` without the GUI alert: a missing file is a fresh config with a new host
    /// UUID; an invalid one is an error (the caller must not overwrite it).
    pub fn load_config(&self) -> Result<ShareConfig, FileError> {
        let path = self.config_path();
        if !path.exists() {
            return Ok(ShareConfig::new(crate::accounts::new_uuid()));
        }
        let c: ShareConfig = serde_json::from_slice(&bounded_read(&path)?)?;
        c.validate()?;
        Ok(c)
    }

    /// `PrivateFiles.save`: drops seen times of removed tokens, writes atomically.
    pub fn save_config(&self, c: &ShareConfig) -> Result<(), FileError> {
        self.prepare()?;
        write_private(
            &self.config_path(),
            &serde_json::to_vec(&c.normalized_for_save())?,
        )
    }

    pub fn load_accounts(&self) -> Result<AccountFile, FileError> {
        let path = self.accounts_path();
        if !path.exists() {
            return Ok(AccountFile::default());
        }
        let file: AccountFile = serde_json::from_slice(&bounded_read(&path)?)?;
        file.validate()?;
        Ok(file)
    }

    /// Read-modify-write of `accounts.json` under an exclusive lock on `accounts.lock` (the same
    /// flock the Mac CLI and app use, so they never interleave).
    pub fn update_accounts<T>(
        &self,
        change: impl FnOnce(&mut AccountFile) -> Result<T, FileError>,
    ) -> Result<T, FileError> {
        self.prepare()?;
        let mut o = OpenOptions::new();
        o.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let lock = o.open(self.root.join("accounts.lock"))?;
        lock.lock()?;
        let mut file = self.load_accounts()?;
        let result = change(&mut file)?;
        file.validate()?;
        write_private(&self.accounts_path(), &serde_json::to_vec(&file)?)?;
        drop(lock);
        Ok(result)
    }

    /// `PrivateFiles.setAccount`: adds or replaces (password change) an account.
    pub fn set_account(&self, username: &str, password: &str) -> Result<(), FileError> {
        let record =
            new_record(username, password, crate::clock::unix_now()).ok_or(WireError::Invalid)?;
        self.update_accounts(|file| {
            file.accounts.retain(|a| a.username != username);
            if file.accounts.len() >= AccountFile::LIMIT {
                return Err(WireError::Oversized.into());
            }
            file.accounts.push(record);
            Ok(())
        })
    }

    /// `PrivateFiles.removeAccount`: true when the account existed.
    pub fn remove_account(&self, username: &str) -> Result<bool, FileError> {
        self.update_accounts(|file| {
            let found = file.accounts.iter().any(|a| a.username == username);
            file.accounts.retain(|a| a.username != username);
            Ok(found)
        })
    }

    /// Random bytes (`PrivateFiles.random`).
    pub fn random(n: usize) -> Result<Vec<u8>, FileError> {
        random_bytes(n).map_err(|_| FileError::Wire(WireError::Invalid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_and_accounts() {
        let dir =
            std::env::temp_dir().join(format!("thermo-core-pf-{}", crate::accounts::new_uuid()));
        let p = PrivateDir::new(&dir);
        let mut c = p.load_config().unwrap();
        assert!(thermo_wire::util::is_uuid(&c.host_id));
        c.clients.insert("a".repeat(64), "x".into());
        c.token_seen = Some(
            [("a".repeat(64), 5.0), ("b".repeat(64), 6.0)]
                .into_iter()
                .collect(),
        );
        p.save_config(&c).unwrap();
        let back = p.load_config().unwrap();
        assert_eq!(back.token_seen.unwrap().len(), 1);
        p.update_accounts(|f| {
            f.accounts.push(
                crate::accounts::record("homehub", "password1", &[1; 16], 100_000, 5.0).unwrap(),
            );
            Ok(())
        })
        .unwrap();
        assert!(p.load_accounts().unwrap().record("homehub").is_some());
        assert!(p.remove_account("homehub").unwrap());
        assert!(!p.remove_account("homehub").unwrap());
        assert!(p.set_account("Bad", "password1").is_err());
        fs::write(p.config_path(), b"{}").unwrap();
        assert!(p.load_config().is_err());
        fs::write(p.config_path(), vec![b' '; MAX_FILE + 1]).unwrap();
        assert!(matches!(
            p.load_config(),
            Err(FileError::Wire(WireError::Oversized))
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(p.accounts_path())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
