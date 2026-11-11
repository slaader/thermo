//! TLS 1.3 with the `ring` provider. The server presents its self-signed P-256 certificate; the
//! client trusts a host by **pin only** (lowercase hex SHA-256 of the leaf certificate DER), exactly
//! like the Mac's `sec_protocol_options_set_verify_block`, but still verifies the TLS 1.3
//! CertificateVerify signature with the certificate's key (proof of possession).

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme,
};
use std::sync::{Arc, Mutex};

/// The process-independent crypto provider (ring).
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Lowercase hex SHA-256 of a certificate (`PrivateFiles.hash(SecCertificateCopyData(cert))`).
pub fn pin_of(cert_der: &[u8]) -> String {
    thermo_core::accounts::sha256_hex(cert_der)
}

/// Accepts exactly the certificate whose pin is `expected`; records the pin it saw either way.
/// With `expected == None` it only reads the pin and fails the handshake (`fetchPin`).
#[derive(Debug)]
pub struct PinVerifier {
    expected: Option<String>,
    seen: Arc<Mutex<Option<String>>>,
}

impl PinVerifier {
    pub fn new(expected: Option<String>) -> (Arc<Self>, Arc<Mutex<Option<String>>>) {
        let seen = Arc::new(Mutex::new(None));
        (
            Arc::new(PinVerifier {
                expected,
                seen: seen.clone(),
            }),
            seen,
        )
    }
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let pin = pin_of(end_entity.as_ref());
        *self.seen.lock().unwrap() = Some(pin.clone());
        match &self.expected {
            Some(e) if *e == pin => Ok(ServerCertVerified::assertion()),
            _ => Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            )),
        }
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }
    /// Verified with ring against the certificate's own key. webpki cannot be used: every Mac
    /// identity is an X.509 **v1** certificate (`/usr/bin/openssl req -x509`, LibreSSL), which webpki
    /// rejects as `UnsupportedCertVersion`. Trust comes from the pin; this proves key possession.
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_signature(message, cert.as_ref(), dss.scheme, dss.signature())
            .then(HandshakeSignatureValid::assertion)
            .ok_or(rustls::Error::InvalidCertificate(
                CertificateError::BadSignature,
            ))
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        SCHEMES.to_vec()
    }
}

/// Client configuration trusting only `expected` (None = read the pin and fail).
pub fn client_config(expected: Option<String>) -> (Arc<ClientConfig>, Arc<Mutex<Option<String>>>) {
    let (verifier, seen) = PinVerifier::new(expected);
    let config = ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("ring supports TLS 1.3")
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    (Arc::new(config), seen)
}

/// Always presents the one identity. Used instead of `with_single_cert`, which runs the
/// certificate through webpki and so refuses the Mac-style X.509 v1 certificate.
#[derive(Debug)]
struct FixedIdentity(Arc<rustls::sign::CertifiedKey>);

impl rustls::server::ResolvesServerCert for FixedIdentity {
    fn resolve(
        &self,
        _hello: rustls::server::ClientHello<'_>,
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        Some(self.0.clone())
    }
}

/// Server configuration: TLS 1.3 only, one certificate, no client authentication. The caller has
/// checked that `key` belongs to `cert` (`TlsIdentity::load`).
pub fn server_config(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> Result<Arc<ServerConfig>, rustls::Error> {
    let signing = rustls::crypto::ring::sign::any_supported_type(&key)?;
    let identity = Arc::new(rustls::sign::CertifiedKey::new(vec![cert], signing));
    let config = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(FixedIdentity(identity)));
    Ok(Arc::new(config))
}

/// SNI / verification name for a host string: an IP address or a DNS name; anything else falls back
/// to a fixed name (verification is by pin, so the name is informational).
pub fn server_name(host: &str) -> ServerName<'static> {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = h.parse::<std::net::IpAddr>() {
        return ServerName::IpAddress(ip.into());
    }
    ServerName::try_from(h.to_string())
        .unwrap_or_else(|_| ServerName::try_from("thermo.invalid").unwrap())
}

/// TLS 1.3 schemes the client offers (P-256 is what every Thermo host uses).
pub const SCHEMES: [SignatureScheme; 6] = [
    SignatureScheme::ECDSA_NISTP256_SHA256,
    SignatureScheme::ECDSA_NISTP384_SHA384,
    SignatureScheme::ED25519,
    SignatureScheme::RSA_PSS_SHA256,
    SignatureScheme::RSA_PSS_SHA384,
    SignatureScheme::RSA_PSS_SHA512,
];

/// One DER element: (tag, content, rest).
fn der(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (first as usize, rest)
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        (
            rest[..n].iter().fold(0usize, |a, b| (a << 8) | *b as usize),
            &rest[n..],
        )
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

/// SubjectPublicKeyInfo of a certificate of any version: (algorithm OID, parameters, key bytes).
pub fn spki(cert: &[u8]) -> Option<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    let (0x30, certificate, _) = der(cert)? else {
        return None;
    };
    let (0x30, mut tbs, _) = der(certificate)? else {
        return None;
    };
    if tbs.first() == Some(&0xa0) {
        tbs = der(tbs)?.2; // [0] version (absent in v1)
    }
    for _ in 0..5 {
        tbs = der(tbs)?.2; // serialNumber, signature, issuer, validity, subject
    }
    let (0x30, info, _) = der(tbs)? else {
        return None;
    };
    let (0x30, alg, rest) = der(info)? else {
        return None;
    };
    let (0x06, oid, params) = der(alg)? else {
        return None;
    };
    let (0x03, bits, _) = der(rest)? else {
        return None;
    };
    let (&0, key) = bits.split_first()? else {
        return None;
    };
    Some((oid.to_vec(), params.to_vec(), key.to_vec()))
}

const OID_EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x22];
const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];
const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];

/// Verifies a TLS 1.3 CertificateVerify signature with the certificate's public key.
pub fn verify_signature(
    message: &[u8],
    cert: &[u8],
    scheme: SignatureScheme,
    signature: &[u8],
) -> bool {
    use ring::signature as sig;
    let Some((oid, params, key)) = spki(cert) else {
        return false;
    };
    let alg: &dyn sig::VerificationAlgorithm = match (scheme, oid.as_slice()) {
        (SignatureScheme::ECDSA_NISTP256_SHA256, OID_EC) if params == OID_P256 => {
            &sig::ECDSA_P256_SHA256_ASN1
        }
        (SignatureScheme::ECDSA_NISTP384_SHA384, OID_EC) if params == OID_P384 => {
            &sig::ECDSA_P384_SHA384_ASN1
        }
        (SignatureScheme::ED25519, OID_ED25519) => &sig::ED25519,
        (SignatureScheme::RSA_PSS_SHA256, OID_RSA) => &sig::RSA_PSS_2048_8192_SHA256,
        (SignatureScheme::RSA_PSS_SHA384, OID_RSA) => &sig::RSA_PSS_2048_8192_SHA384,
        (SignatureScheme::RSA_PSS_SHA512, OID_RSA) => &sig::RSA_PSS_2048_8192_SHA512,
        _ => return false,
    };
    sig::UnparsedPublicKey::new(alg, &key)
        .verify(message, signature)
        .is_ok()
}
