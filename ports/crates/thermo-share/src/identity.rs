//! `TLSIdentity` from `Sources/ThermoApp/Sharing.swift`: a self-signed P-256 certificate,
//! CN "Thermo Local Host", 10 years, stored as `identity-v4/key.pem` (PKCS#8) + `identity-v4/cert.der`
//! in the private sharing directory. Created in a staging folder and renamed into place, so a crash
//! never leaves half an identity; a legacy `tls-key-v3.pem` + `tls-cert-v3.der` pair is migrated.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::fs;
use std::io;
use std::path::Path;
use thermo_core::private_files::PrivateDir;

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

fn private_write(path: &Path, data: &[u8]) -> io::Result<()> {
    fs::write(path, data)?;
    chmod600(path)
}

fn chmod600(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    let _ = path;
    Ok(())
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
                chmod600(&key)?;
                chmod600(&cert)?;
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
        chmod600(&key_file)?;
        chmod600(&cert_file)?;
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
}
