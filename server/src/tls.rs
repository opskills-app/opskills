//! Which crypto library TLS uses: ring, named here once.
//!
//! The HTTP and mail clients (ureq, lettre) are built on rustls, and each can bring a
//! crypto library of its own choosing. ureq's `rustls` feature moved from ring to
//! aws-lc-rs in 3.6, which needs a C compiler and cmake to build. So ureq is built
//! without one (`rustls-no-provider`), and the process's default is set here; both
//! clients use the process's default when there is one.

use std::sync::Once;

/// Make ring the process's crypto library for TLS. Called first thing in `main`, and
/// again wherever a server is put together without `main` (the tests); only the first
/// call does anything.
pub fn use_ring() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // rustls 0.23.48 marks its ring provider as deprecated, because ring has no
        // post-quantum key exchange. OpSkills stays on ring: static programs, built
        // without a C toolchain.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        // An error means a provider is already set, which is as good.
        let _ = provider.install_default();
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn ring_is_the_default_once_asked_for() {
        super::use_ring();
        super::use_ring();
        let provider = rustls::crypto::CryptoProvider::get_default().expect("a default provider");
        // ring's random source and aws-lc-rs's print different names.
        assert!(format!("{:?}", provider.secure_random).contains("Ring"), "{:?}", provider.secure_random);
    }

    /// A dependency update can bring in another TLS library without a line of ours
    /// changing (ureq 3.6 did). The lock file is what gets built, so it is read here.
    #[test]
    fn the_lock_file_has_no_other_tls_library() {
        let lock = include_str!("../Cargo.lock");
        for name in ["aws-lc-rs", "aws-lc-sys", "aws-lc-fips-sys", "native-tls", "openssl-sys"] {
            assert!(
                !lock.contains(&format!("name = \"{name}\"")),
                "Cargo.lock has {name}: OpSkills uses rustls with ring only (see tls.rs). Look at which dependency's feature brings it in."
            );
        }
    }
}
