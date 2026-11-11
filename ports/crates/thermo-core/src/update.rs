//! Update envelope verification and hashing (`UpdateSignature`, `UpdateHash`, `UpdateArchive` in
//! `Sources/ThermoCore/Updates.swift`). Data model: `thermo_wire::updates`.
//!
//! Order of checks is the Swift order: trusted keys present, envelope ≤ 128 KiB, JSON, format and
//! version, 1–4 signatures, manifest base64 ≤ 64 KiB, every signature 64 bytes of base64, at least
//! one signature from a trusted key; only then is the manifest parsed and validated.

use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use std::io::Read;
use std::path::Path;
pub use thermo_wire::updates::*;
use thermo_wire::util::{base64_decode, base64_encode, hex};

/// Trusted keys as raw 32-byte keys (invalid entries are dropped, as Swift's `publicKeys`).
pub fn public_keys(base64: &[String]) -> Vec<[u8; 32]> {
    base64.iter().filter_map(|k| public_key_bytes(k)).collect()
}

/// Swift `UpdateSignature.verify`: returns the exact signed manifest bytes and the trusted keys
/// (base64) that signed them. Never decodes unsigned bytes.
pub fn verify(
    envelope: &[u8],
    trusted_keys: &[String],
) -> Result<(Vec<u8>, Vec<String>), UpdateError> {
    let keys = public_keys(trusted_keys);
    if keys.is_empty() {
        return Err(UpdateError::NoTrustedKey);
    }
    if envelope.len() > UpdateEnvelope::MAX_BYTES {
        return Err(UpdateError::InvalidEnvelope("too large".into()));
    }
    let env: UpdateEnvelope = serde_json::from_slice(envelope)
        .map_err(|_| UpdateError::InvalidEnvelope("not JSON".into()))?;
    if env.format != UpdateEnvelope::FORMAT_NAME || env.version != 1 {
        return Err(UpdateError::InvalidEnvelope("unknown format".into()));
    }
    if !(1..=4).contains(&env.signatures.len()) {
        return Err(UpdateError::InvalidEnvelope(
            "expected 1–4 signatures".into(),
        ));
    }
    let manifest = base64_decode(&env.manifest)
        .filter(|m| m.len() <= UpdateManifest::MAX_BYTES)
        .ok_or_else(|| {
            UpdateError::InvalidEnvelope("manifest is not base64 or too large".into())
        })?;
    let mut signers: Vec<String> = vec![];
    for s in &env.signatures {
        let raw = base64_decode(&s.signature)
            .filter(|r| r.len() == 64)
            .ok_or(UpdateError::BadSignature)?;
        for k in &keys {
            if UnparsedPublicKey::new(&ED25519, k)
                .verify(&manifest, &raw)
                .is_ok()
            {
                let ks = base64_encode(k);
                if !signers.contains(&ks) {
                    signers.push(ks);
                }
            }
        }
    }
    if signers.is_empty() {
        return Err(UpdateError::BadSignature);
    }
    Ok((manifest, signers))
}

/// Verify, then decode and validate (Swift `UpdateSignature.open`).
pub fn open(envelope: &[u8], trusted_keys: &[String]) -> Result<UpdateManifest, UpdateError> {
    UpdateManifest::decode(&verify(envelope, trusted_keys)?.0)
}

/// An Ed25519 signing key from its 32-byte seed (CryptoKit `rawRepresentation`).
pub fn signing_key(seed: &[u8; 32]) -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(seed).expect("32-byte seed")
}

/// Base64 raw public key of a signing key.
pub fn key_string(key: &Ed25519KeyPair) -> String {
    base64_encode(key.public_key().as_ref())
}

/// Swift `UpdateSignature.seal`: an envelope over the exact `manifest` bytes signed by every key.
pub fn seal(manifest: &[u8], keys: &[&Ed25519KeyPair]) -> Vec<u8> {
    let signatures = keys
        .iter()
        .map(|k| Signature {
            key: key_string(k),
            signature: base64_encode(k.sign(manifest).as_ref()),
        })
        .collect();
    UpdateEnvelope::new(manifest, signatures).encoded()
}

/// Lowercase hex SHA-256 of bytes (`UpdateHash.data`).
pub fn sha256_hex(data: &[u8]) -> String {
    crate::accounts::sha256_hex(data)
}

/// Streams a file: (SHA-256 hex, byte count) (`UpdateHash.file`).
pub fn sha256_file(path: &Path) -> std::io::Result<(String, u64)> {
    let mut f = std::fs::File::open(path)?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 1 << 20];
    let mut n = 0u64;
    loop {
        let k = f.read(&mut buf)?;
        if k == 0 {
            break;
        }
        ctx.update(&buf[..k]);
        n += k as u64;
    }
    Ok((hex(ctx.finish().as_ref()), n))
}

/// Error of [`verify_archive`].
#[derive(Debug)]
pub enum ArchiveError {
    Io(std::io::Error),
    Update(UpdateError),
}

/// `UpdateArchive.verify`: size first (cheap, bounds the hash), then SHA-256.
pub fn verify_archive(path: &Path, m: &UpdateManifest) -> Result<(), ArchiveError> {
    let size = std::fs::metadata(path).map_err(ArchiveError::Io)?.len();
    if size as i64 != m.size {
        return Err(ArchiveError::Update(UpdateError::SizeMismatch));
    }
    let (hash, count) = sha256_file(path).map_err(ArchiveError::Io)?;
    if count as i64 != m.size {
        return Err(ArchiveError::Update(UpdateError::SizeMismatch));
    }
    if hash != m.sha256 {
        return Err(ArchiveError::Update(UpdateError::HashMismatch));
    }
    Ok(())
}
