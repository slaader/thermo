//! `TLSIdentity` from `Sources/ThermoApp/Sharing.swift`: a self-signed P-256 certificate,
//! CN "Thermo Local Host", 10 years, stored as `identity-v4/key.pem` (PKCS#8) + `identity-v4/cert.der`
//! in the private sharing directory. Created in a staging folder and renamed into place, so a crash
//! never leaves half an identity; a legacy `tls-key-v3.pem` + `tls-cert-v3.der` pair is migrated.
//! The staging folder, `identity-v4` and both files are private ([`ensure_private_dir`] /
//! [`ensure_private_file`]: 0700/0600 like the Mac's chmod; a protected user + SYSTEM DACL on
//! Windows), and loading refuses a key that cannot be made private.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::fs;
use std::io;
use std::path::Path;
use thermo_core::private_files::{ensure_private_dir, ensure_private_file, PrivateDir};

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

/// Written inside the already private staging folder, so the file inherits its owner-only access
/// from creation; then made explicitly private.
fn private_write(path: &Path, data: &[u8]) -> io::Result<()> {
    fs::write(path, data)?;
    ensure_private_file(path)
}

impl TlsIdentity {
    /// Loads `identity-v4`, creating it first when missing.
    pub fn load_or_create(dir: &PrivateDir) -> io::Result<Self> {
        dir.prepare()?;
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
                let (old_key, old_cert) = (
                    dir.root.join("tls-key-v3.pem"),
                    dir.root.join("tls-cert-v3.der"),
                );
                if old_key.exists() && old_cert.exists() {
                    fs::copy(&old_key, &key)?;
                    fs::copy(&old_cert, &cert)?;
                } else {
                    let (pem, der) = generate()?;
                    private_write(&key, pem.as_bytes())?;
                    private_write(&cert, &der)?;
                }
                ensure_private_file(&key)?;
                ensure_private_file(&cert)?;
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
        ensure_private_file(&key_file)?;
        ensure_private_file(&cert_file)?;
        let pem = fs::read(&key_file)?;
        let key =
            PrivateKeyDer::from_pem_slice(&pem).map_err(|e| invalid(&format!("key.pem: {e}")))?;
        let cert = CertificateDer::from(fs::read(&cert_file)?);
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
}
