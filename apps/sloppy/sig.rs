// SPDX-License-Identifier: MIT
//! Ed25519 verification (RFC 8032, pure), for the catalog's signatures: salty (Apache-2.0 OR MIT), the smaller of the
//! two measured in this app (+10.6 KB against ed25519-compact's +18.3 KB with opt_size; docs/CATALOG.md), or
//! ed25519-compact (MIT) with `--cfg sloppy_sig="compact"` (make SLOPPY_SIG=compact).

/// The production catalog keys (public halves only; the private halves are held offline by the
/// SloppyLoops maintainers and are in no repository):
/// the current one, f217419e..., and the next, 5aa55d4d..., for a rotation without a new picker.
pub const RELEASE_KEYS: [[u8; 32]; 2] = [
    [0xf2, 0x17, 0x41, 0x9e, 0xc3, 0x9a, 0x40, 0x84, 0xa0, 0x7e, 0x42, 0xe3, 0x3b, 0x45, 0xfb, 0xff, 0x13, 0xb2, 0x50, 0x71, 0x00, 0x6c, 0x17, 0x8c, 0x88, 0x99, 0x3d, 0xfd, 0xdf, 0xcf, 0x94, 0x19],
    [0x5a, 0xa5, 0x5d, 0x4d, 0x39, 0x18, 0xfc, 0x36, 0xa1, 0x3b, 0x7f, 0x96, 0x3e, 0xd7, 0xbd, 0x93, 0xf9, 0xc5, 0xb3, 0x0f, 0x82, 0xe9, 0x0e, 0xb0, 0x08, 0xe4, 0x2b, 0x4c, 0x16, 0x67, 0xfc, 0x45],
];
/// The development key (its private half is in no repository; only development builds take it, never a release).
pub const DEV_KEY: [u8; 32] = *include_bytes!("catalog_key.bin");
/// A development build's keys: the production ones and the development one.
pub const DEV_KEYS: [[u8; 32]; 3] = [RELEASE_KEYS[0], RELEASE_KEYS[1], DEV_KEY];

/// The keys this build accepts a catalog from: exactly the production ones in a release build (`--cfg
/// sloppy_release`, make SLOPPY_RELEASE=1), and the development key too otherwise. A signed file names its key by
/// key id (catalog.rs).
pub fn keys() -> &'static [[u8; 32]] {
    if cfg!(sloppy_release) { &RELEASE_KEYS } else { &DEV_KEYS }
}

#[cfg(sloppy_sig = "compact")]
pub fn verify(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    let pk = ed25519_compact::PublicKey::new(*public);
    pk.verify(message, &ed25519_compact::Signature::new(*signature)).is_ok()
}

#[cfg(not(any(sloppy_sig = "compact", sloppy_sig = "none")))]
pub fn verify(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    let Ok(pk) = salty::PublicKey::try_from(public) else { return false };
    pk.verify(message, &salty::Signature::from(signature)).is_ok()
}

/// No verification at all (refuses everything): only to measure what the others cost (make SLOPPY_SIG=none).
#[cfg(sloppy_sig = "none")]
pub fn verify(_: &[u8; 32], _: &[u8], _: &[u8; 64]) -> bool {
    false
}
