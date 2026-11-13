//! `TLSIdentity` from `Sources/ThermoApp/Sharing.swift`: a self-signed P-256 certificate,
//! CN "Thermo Local Host", 10 years, stored as `identity-v4/key.pem` (PKCS#8) + `identity-v4/cert.der`
//! in the private sharing directory. Created in a staging folder and renamed into place, so a crash
//! never leaves half an identity; a legacy `tls-key-v3.pem` + `tls-cert-v3.der` pair is migrated.
//! The staging folder, `identity-v4` and both files are private ([`ensure_private_dir`] /
//! [`ensure_private_file`]: 0700/0600 like the Mac's chmod; a protected user + SYSTEM DACL on
//! Windows), and loading refuses a key that cannot be made private. Key and certificate are read
//! through the handle that was checked ([`read_private`]). The legacy v3 pair stays where it is,
//! like on the Mac (which copies it and keeps it under its 0700 directory), but it is the active key
//! after migration, so it is made private before it is read and on every later load; if it cannot
//! be, nothing is created or loaded.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::fs;
use std::io;
use std::path::Path;
use thermo_core::private_files::{
    ensure_private_dir, ensure_private_file, read_private, write_private, PrivateDir,
};

/// A loaded identity and its pin.
#[derive(Debug)]
pub struct TlsIdentity {
    pub cert: CertificateDer<'static>,
    pub key: PrivateKeyDer<'static>,
    /// Lowercase hex SHA-256 of `cert`.
    pub pin: String,
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

/// A new self-signed P-256 certificate (PEM key, DER cert) valid from now for 3650 days.
pub fn generate() -> io::Result<(String, Vec<u8>)> {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|e| invalid(&e.to_string()))?;
    let mut params =
        rcgen::CertificateParams::new(Vec::<String>::new()).map_err(|e| invalid(&e.to_string()))?;
    let mut dn = rcgen::DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, "Thermo Local Host");
    params.distinguished_name = dn;
    let now = std::time::SystemTime::now();
    params.not_before = now.into();
    params.not_after = (now + std::time::Duration::from_secs(3650 * 86400)).into();
    let cert = params
        .self_signed(&key)
        .map_err(|e| invalid(&e.to_string()))?;
    Ok((key.serialize_pem(), cert.der().to_vec()))
}

/// Created new and protected on its own handle before the bytes are written (atomic rename).
fn private_write(path: &Path, data: &[u8]) -> io::Result<()> {
    write_private(path, data).map_err(Into::into)
}

/// `tls-key-v3.pem` / `tls-cert-v3.der` (the older Mac identity, migrated into `identity-v4`).
fn legacy(dir: &PrivateDir) -> (std::path::PathBuf, std::path::PathBuf) {
    (
        dir.root.join("tls-key-v3.pem"),
        dir.root.join("tls-cert-v3.der"),
    )
}

impl TlsIdentity {
    /// Loads `identity-v4`, creating it first when missing.
    pub fn load_or_create(dir: &PrivateDir) -> io::Result<Self> {
        // Checked and pinned for the whole creation: the stage, the key and the rename stay in
        // the directory that was checked.
        let _pin = dir.pin()?;
        // A legacy key is (or becomes) the active key: private before anything else happens.
        let (old_key, old_cert) = legacy(dir);
        for old in [&old_key, &old_cert] {
            if fs::symlink_metadata(old).is_ok() {
                ensure_private_file(old)?;
            }
        }
        let folder = dir.identity_dir();
        if !folder.exists() {
            let stage = dir.root.join(format!(
                "identity-stage-{}",
                thermo_core::accounts::new_uuid()
            ));
            fs::create_dir(&stage)?;
            let result = (|| {
                ensure_private_dir(&stage)?;
                let (key, cert) = (stage.join("key.pem"), stage.join("cert.der"));
                if old_key.exists() && old_cert.exists() {
                    // Bytes from the checked handles into files created private.
                    private_write(&key, &read_private(&old_key)?)?;
                    private_write(&cert, &read_private(&old_cert)?)?;
                } else {
                    let (pem, der) = generate()?;
                    private_write(&key, pem.as_bytes())?;
                    private_write(&cert, &der)?;
                }
                fs::rename(&stage, &folder)
            })();
            if result.is_err() {
                let _ = fs::remove_dir_all(&stage);
            }
            result?;
        }
        Self::load(&folder)
    }

    /// Loads key.pem + cert.der and checks that the key belongs to the certificate.
    pub fn load(folder: &Path) -> io::Result<Self> {
        let (key_file, cert_file) = (folder.join("key.pem"), folder.join("cert.der"));
        ensure_private_dir(folder)?;
        let pem = read_private(&key_file)?;
        let key =
            PrivateKeyDer::from_pem_slice(&pem).map_err(|e| invalid(&format!("key.pem: {e}")))?;
        let cert = CertificateDer::from(read_private(&cert_file)?);
        if let PrivateKeyDer::Pkcs8(p8) = &key {
            let rng = ring::rand::SystemRandom::new();
            let pair = ring::signature::EcdsaKeyPair::from_pkcs8(
                &ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING,
                p8.secret_pkcs8_der(),
                &rng,
            )
            .map_err(|_| invalid("key.pem is not a P-256 key"))?;
            use ring::signature::KeyPair;
            let public = pair.public_key().as_ref();
            if !cert.as_ref().windows(public.len()).any(|w| w == public) {
                return Err(invalid("key.pem does not belong to cert.der"));
            }
        }
        let pin = crate::tls::pin_of(cert.as_ref());
        Ok(TlsIdentity { cert, key, pin })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn create_load_and_mismatch() {
        let root = std::env::temp_dir().join(format!(
            "thermo-share-id-{}",
            thermo_core::accounts::new_uuid()
        ));
        let dir = PrivateDir::new(&root);
        let a = TlsIdentity::load_or_create(&dir).unwrap();
        let b = TlsIdentity::load_or_create(&dir).unwrap();
        assert_eq!(a.pin, b.pin);
        assert_eq!(a.pin.len(), 64);
        // A different key next to the certificate is refused.
        let (pem, _) = generate().unwrap();
        fs::write(dir.identity_dir().join("key.pem"), pem).unwrap();
        assert!(TlsIdentity::load(&dir.identity_dir()).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    /// Review finding 5: an identity created in, or already present in, a directory with a broader
    /// inherited ACL ends up private (folder, key and certificate), before the key is used.
    #[test]
    fn identity_in_a_broad_directory_is_made_private() {
        use thermo_core::private_files::is_private;
        let parent = std::env::temp_dir().join(format!(
            "thermo-share-id-broad-{}",
            thermo_core::accounts::new_uuid()
        ));
        fs::create_dir_all(&parent).unwrap();
        #[cfg(windows)]
        {
            let out = std::process::Command::new("icacls")
                .arg(&parent)
                .args(["/grant", "*S-1-5-32-545:(OI)(CI)F"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&parent, fs::Permissions::from_mode(0o777)).unwrap();
        }
        // Fresh identity.
        let dir = PrivateDir::new(parent.join("fresh"));
        let a = TlsIdentity::load_or_create(&dir).unwrap();
        for p in [
            dir.root.clone(),
            dir.identity_dir(),
            dir.identity_dir().join("key.pem"),
            dir.identity_dir().join("cert.der"),
        ] {
            assert!(is_private(&p).unwrap(), "{}", p.display());
        }
        // An existing identity copied in with broad permissions (folder and files).
        let copied = parent.join("copied");
        fs::create_dir_all(copied.join("identity-v4")).unwrap();
        for f in ["key.pem", "cert.der"] {
            let to = copied.join("identity-v4").join(f);
            fs::copy(dir.identity_dir().join(f), &to).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&to, fs::Permissions::from_mode(0o644)).unwrap();
            }
            #[cfg(windows)]
            {
                let out = std::process::Command::new("icacls")
                    .arg(&to)
                    .args(["/reset"])
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{out:?}");
            }
            assert!(!is_private(&to).unwrap(), "{}", to.display());
        }
        let copied = PrivateDir::new(copied);
        let b = TlsIdentity::load_or_create(&copied).unwrap();
        assert_eq!(a.pin, b.pin);
        for f in ["key.pem", "cert.der"] {
            assert!(is_private(&copied.identity_dir().join(f)).unwrap());
        }
        assert!(is_private(&copied.identity_dir()).unwrap());
        fs::remove_dir_all(parent).unwrap();
    }

    fn broad(path: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        #[cfg(windows)]
        {
            // An explicit entry: it survives securing the enclosing directory.
            let out = std::process::Command::new("icacls")
                .arg(path)
                .args(["/grant", "*S-1-5-32-545:(R)"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        assert!(!thermo_core::private_files::is_private(path).unwrap());
    }

    /// No ordinary principal can read `path` (Windows: a token restricted to BUILTIN\Users).
    fn unreadable_by_others(path: &Path) {
        assert!(
            thermo_core::private_files::is_private(path).unwrap(),
            "{}",
            path.display()
        );
        #[cfg(windows)]
        assert!(
            !thermo_core::private_files::test_hooks::users_can_read(path),
            "{}",
            path.display()
        );
    }

    fn legacy_dir(tag: &str) -> (PrivateDir, String) {
        let dir = PrivateDir::new(std::env::temp_dir().join(format!(
            "thermo-share-id-{tag}-{}",
            thermo_core::accounts::new_uuid()
        )));
        dir.prepare().unwrap();
        let (pem, der) = generate().unwrap();
        let (old_key, old_cert) = legacy(&dir);
        fs::write(&old_key, pem).unwrap();
        fs::write(&old_cert, &der).unwrap();
        broad(&old_key);
        broad(&old_cert);
        #[cfg(windows)]
        assert!(thermo_core::private_files::test_hooks::users_can_read(
            &old_key
        ));
        (dir, crate::tls::pin_of(&der))
    }

    /// Review round 2, finding 12: the legacy v3 key is the active key after migration; neither
    /// copy may stay readable by others, also when a v4 folder already exists (leftover legacy).
    #[test]
    fn legacy_v3_migration_leaves_no_readable_key() {
        let (dir, pin) = legacy_dir("v3");
        let id = TlsIdentity::load_or_create(&dir).unwrap();
        assert_eq!(id.pin, pin, "migrated, not regenerated");
        let (old_key, old_cert) = legacy(&dir);
        assert_eq!(
            fs::read(&old_key).unwrap(),
            fs::read(dir.identity_dir().join("key.pem")).unwrap()
        );
        for p in [
            old_key.clone(),
            old_cert.clone(),
            dir.identity_dir().join("key.pem"),
            dir.identity_dir().join("cert.der"),
        ] {
            unreadable_by_others(&p);
        }
        // Already migrated, legacy files broad again (an earlier, unfixed migration): protected
        // on the next load.
        broad(&old_key);
        broad(&old_cert);
        assert_eq!(TlsIdentity::load_or_create(&dir).unwrap().pin, pin);
        unreadable_by_others(&old_key);
        unreadable_by_others(&old_cert);
        fs::remove_dir_all(&dir.root).unwrap();
    }

    /// Finding 12: if the legacy key cannot be made private, nothing is created or used.
    #[test]
    fn legacy_repair_failure_aborts_before_v4() {
        let (dir, _) = legacy_dir("v3-fail");
        thermo_core::private_files::test_hooks::fail_repair(true);
        let result = TlsIdentity::load_or_create(&dir);
        thermo_core::private_files::test_hooks::fail_repair(false);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(!dir.identity_dir().exists());
        let staged = fs::read_dir(&dir.root)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("identity-stage-")
            })
            .count();
        assert_eq!(staged, 0);
        fs::remove_dir_all(&dir.root).unwrap();
    }

    /// Review round 2, finding 13 for the identity: `identity-v4` is swapped for another
    /// identity after key.pem passed its check. The checked key is used, or loading refuses.
    #[test]
    fn identity_swap_after_check_is_not_loaded() {
        let root = std::env::temp_dir().join(format!(
            "thermo-share-id-swap-{}",
            thermo_core::accounts::new_uuid()
        ));
        let dir = PrivateDir::new(&root);
        let original = TlsIdentity::load_or_create(&dir).unwrap().pin;
        let other = PrivateDir::new(root.join("other"));
        let replacement = TlsIdentity::load_or_create(&other).unwrap().pin;
        let (folder, theirs) = (dir.identity_dir(), other.identity_dir());
        let done = std::cell::Cell::new(false);
        thermo_core::private_files::test_hooks::on_stage(Some(Box::new(move |at, path| {
            if at == "checked" && path.ends_with("key.pem") && !done.replace(true) {
                let aside = folder.with_file_name("identity-v4.moved");
                match fs::rename(&folder, &aside) {
                    Ok(()) => fs::rename(&theirs, &folder).unwrap(),
                    Err(e) => println!("identity swap refused while key.pem is open: {e}"),
                }
            }
        })));
        let result = TlsIdentity::load(&dir.identity_dir());
        thermo_core::private_files::test_hooks::on_stage(None);
        match result {
            Ok(id) => {
                assert_eq!(id.pin, original);
                assert_ne!(id.pin, replacement);
            }
            // The swapped-in certificate does not belong to the checked key: refused.
            Err(e) => println!("refused: {e}"),
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// Review round 3, finding 17 for the TLS key: no foreign handle on the new key file, and the
    /// checked Sharing directory cannot be swapped while the identity is created.
    #[test]
    fn foreign_reader_gets_no_handle_on_a_new_key() {
        let parent = std::env::temp_dir().join(format!(
            "thermo-share-id-reader-{}",
            thermo_core::accounts::new_uuid()
        ));
        let root = parent.join("Sharing");
        fs::create_dir_all(&root).unwrap();
        #[cfg(windows)]
        {
            let out = std::process::Command::new("icacls")
                .arg(&parent)
                .args(["/grant", "*S-1-5-32-545:(OI)(CI)F"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o777)).unwrap();
        }
        let dir = PrivateDir::new(&root);
        let attack = thermo_core::private_files::test_hooks::ForeignReader::arm(&root);
        let id = TlsIdentity::load_or_create(&dir).unwrap();
        let temp = attack.temp().expect("no temporary file observed");
        assert!(
            temp.to_string_lossy().contains("key.pem"),
            "{}",
            temp.display()
        );
        assert!(
            attack.leaked().is_none(),
            "another principal holds a read handle on the new private key"
        );
        let (born_private, acl) = attack.temp_at_creation().unwrap();
        println!("{acl}");
        assert!(born_private, "key file not private when created");
        #[cfg(windows)]
        assert_eq!(attack.swap_refused(), Some(true));
        drop(attack);
        assert_eq!(id.pin.len(), 64);
        fs::remove_dir_all(parent).unwrap();
    }
}
