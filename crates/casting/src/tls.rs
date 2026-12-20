//! The cryptography behind every HTTPS and Chromecast connection: ring.
//!
//! rustls marks ring as deprecated since 0.23.48 because it has no
//! post-quantum key exchange. It still works and gets fixes; the replacement,
//! aws-lc-rs, is a large C build. This is the one place to change it.

use rustls::crypto::CryptoProvider;

#[allow(deprecated)]
pub fn provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Make it the default. ureq is built without its own, so HTTPS requests
/// panic until this ran: first thing in main(), and in tests that go online.
pub fn install() {
    let _ = provider().install_default();
}
