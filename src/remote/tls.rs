//! TLS (WebDAV en HTTPS, FTPS) : certificats vérifiés par les autorités reconnues par Windows,
//! ou certificat auto-signé accepté explicitement par son empreinte SHA-256 (cas courant des NAS).
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex, OnceLock};

#[allow(deprecated)]
pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    static P: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();
    P.get_or_init(|| Arc::new(rustls::crypto::ring::default_provider())).clone()
}

pub fn fingerprint(cert: &[u8]) -> String {
    let d = Sha256::digest(cert);
    d.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

fn roots() -> Arc<RootCertStore> {
    static R: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    R.get_or_init(|| {
        let mut store = RootCertStore::empty();
        // Magasin de certificats du système (Windows), puis les autorités Mozilla en secours.
        let native = rustls_native_certs::load_native_certs();
        for c in native.certs {
            let _ = store.add(c);
        }
        store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Arc::new(store)
    })
    .clone()
}

/// Vérificateur : chaîne de confiance normale, ou empreinte épinglée si l'utilisateur l'a acceptée.
#[derive(Debug)]
pub struct Verifier {
    inner: Arc<rustls::client::WebPkiServerVerifier>,
    pin: String,
    /// Empreinte vue lors de la poignée de main (pour la proposer à l'utilisateur en cas de refus).
    pub seen: Mutex<String>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let fp = fingerprint(end_entity.as_ref());
        *self.seen.lock().unwrap() = fp.clone();
        if !self.pin.is_empty() {
            return if fp.eq_ignore_ascii_case(&self.pin) {
                Ok(ServerCertVerified::assertion())
            } else {
                Err(Error::General(format!("le certificat du serveur a changé (empreinte {fp})")))
            };
        }
        self.inner.verify_server_cert(end_entity, intermediates, server_name, ocsp, now)
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &provider().signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &provider().signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider().signature_verification_algorithms.supported_schemes()
    }
}

pub fn client_config(pin: &str) -> (Arc<ClientConfig>, Arc<Verifier>) {
    let inner = rustls::client::WebPkiServerVerifier::builder_with_provider(roots(), provider())
        .build()
        .expect("vérificateur TLS");
    let v = Arc::new(Verifier { inner, pin: pin.trim().to_string(), seen: Mutex::new(String::new()) });
    let cfg = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("versions TLS")
        .dangerous()
        .with_custom_certificate_verifier(v.clone())
        .with_no_client_auth();
    (Arc::new(cfg), v)
}

/// Message clair pour un échec de certificat, avec l'empreinte à accepter si l'utilisateur fait confiance au serveur.
pub fn explain(e: &std::io::Error, v: &Verifier) -> std::io::Error {
    let msg = e.to_string();
    let seen = v.seen.lock().unwrap().clone();
    if (msg.contains("certificate") || msg.contains("Certificate") || msg.contains("UnknownIssuer") || msg.contains("certificat")) && !seen.is_empty() {
        let why = if msg.contains("UnknownIssuer") || msg.contains("CaUsedAsEndEntity") || msg.contains("SelfSigned") {
            "le certificat du serveur est auto-signé ou émis par une autorité inconnue".to_string()
        } else if msg.contains("NotValidForName") {
            "le certificat n'a pas été émis pour ce nom de serveur".to_string()
        } else if msg.contains("Expired") {
            "le certificat du serveur a expiré".to_string()
        } else {
            msg.clone()
        };
        return super::err(format!("CERTIFICAT NON RECONNU : {why}. Empreinte SHA-256 du serveur : {seen}"));
    }
    std::io::Error::new(e.kind(), msg)
}
