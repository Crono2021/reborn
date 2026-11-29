//! TLS client configuration shared by NNTP and HTTP clients.
//!
//! * Crypto provider: `ring` (portable, no C toolchain requirements beyond cc).
//! * Certificate validation is **always** on. Default trust is the operating
//!   system store (rustls-platform-verifier), so corporate/user-installed CAs
//!   work as users expect.
//! * For self-hosted servers with a private CA, an extra CA in PEM format can
//!   be supplied; certificates are then validated against that CA only.
//!   There is deliberately no "accept invalid certificates"
//!   option anywhere in the code base.

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum TlsConfigError {
    #[error("invalid CA certificate PEM: {0}")]
    InvalidCa(String),
    #[error("TLS configuration error: {0}")]
    Rustls(#[from] rustls::Error),
}

pub fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Installs `ring` as the process-wide default provider (idempotent). Needed
/// by libraries that build their own rustls config (e.g. reqwest).
pub fn install_default_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Builds a validating client config. `extra_ca_pem`: optional private CA.
pub fn client_config(extra_ca_pem: Option<&[u8]>) -> Result<Arc<ClientConfig>, TlsConfigError> {
    let builder = ClientConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()?;
    let config = match extra_ca_pem {
        None => {
            use rustls_platform_verifier::BuilderVerifierExt;
            builder.with_platform_verifier()?.with_no_client_auth()
        }
        Some(pem) => {
            let mut roots = RootCertStore::empty();
            let mut added = 0;
            for cert in CertificateDer::pem_slice_iter(pem) {
                let cert = cert.map_err(|e| TlsConfigError::InvalidCa(e.to_string()))?;
                roots
                    .add(cert)
                    .map_err(|e| TlsConfigError::InvalidCa(e.to_string()))?;
                added += 1;
            }
            if added == 0 {
                return Err(TlsConfigError::InvalidCa("no certificates found".into()));
            }
            builder.with_root_certificates(roots).with_no_client_auth()
        }
    };
    Ok(Arc::new(config))
}
