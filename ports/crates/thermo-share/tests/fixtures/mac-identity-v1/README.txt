Throwaway test identity (NOT used by any host): made with exactly the command of
TLSIdentity in Sources/ThermoApp/Sharing.swift (/usr/bin/openssl, LibreSSL 3.3.6):

  /usr/bin/openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
    -pkeyopt ec_param_enc:named_curve -nodes -keyout key.pem -out cert.der -outform DER \
    -days 3650 -subj "/CN=Thermo Local Host"

LibreSSL writes an X.509 v1 certificate, which webpki refuses (UnsupportedCertVersion); the Rust
client must still connect to it. Used by thermo-share tests/loopback.rs.
