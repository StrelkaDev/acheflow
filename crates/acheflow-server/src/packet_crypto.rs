use openssl::{
    derive::Deriver,
    error::ErrorStack,
    md::Md,
    pkey::{Id, PKey, Private},
    pkey_ctx::PkeyCtx,
    symm::{Cipher, decrypt_aead, encrypt_aead},
};

pub(crate) struct Ciphertext {
    pub nonce: [u8; 12],
    pub tag: [u8; 16],
    pub bytes: Vec<u8>,
}

pub(crate) fn shared_key(
    local: &PKey<Private>,
    peer: &[u8; 32],
    domain: &[u8],
    context: &[u8],
) -> Result<[u8; 32], ErrorStack> {
    let peer = PKey::public_key_from_raw_bytes(peer, Id::X25519)?;
    let mut deriver = Deriver::new(local)?;
    deriver.set_peer(&peer)?;
    let seed = deriver.derive_to_vec()?;
    let mut hkdf = PkeyCtx::new_id(Id::HKDF)?;
    hkdf.derive_init()?;
    hkdf.set_hkdf_md(Md::sha256())?;
    hkdf.set_hkdf_key(&seed)?;
    // Some OpenSSL releases replace the previous info on a second call.
    hkdf.add_hkdf_info(&[domain, context].concat())?;
    let mut key = [0; 32];
    hkdf.derive(Some(&mut key))?;
    Ok(key)
}

pub(crate) fn seal(key: &[u8; 32], context: &[u8], bytes: &[u8]) -> Result<Ciphertext, ErrorStack> {
    let (mut nonce, mut tag) = ([0; 12], [0; 16]);
    openssl::rand::rand_bytes(&mut nonce)?;
    let bytes = encrypt_aead(
        Cipher::aes_256_gcm(),
        key,
        Some(&nonce),
        context,
        bytes,
        &mut tag,
    )?;
    Ok(Ciphertext { nonce, tag, bytes })
}

pub(crate) fn open(
    key: &[u8; 32],
    context: &[u8],
    nonce: &[u8; 12],
    tag: &[u8; 16],
    bytes: &[u8],
) -> Result<Vec<u8>, ErrorStack> {
    decrypt_aead(Cipher::aes_256_gcm(), key, Some(nonce), context, bytes, tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_key_has_identical_wire_derivation_across_openssl_versions() {
        // RFC 7748 X25519 example with HKDF-SHA256 info "domaincontext".
        let local = PKey::private_key_from_raw_bytes(
            &[
                0x77, 0x07, 0x6d, 0x0a, 0x73, 0x18, 0xa5, 0x7d, 0x3c, 0x16, 0xc1, 0x72, 0x51, 0xb2,
                0x66, 0x45, 0xdf, 0x4c, 0x2f, 0x87, 0xeb, 0xc0, 0x99, 0x2a, 0xb1, 0x77, 0xfb, 0xa5,
                0x1d, 0xb9, 0x2c, 0x2a,
            ],
            Id::X25519,
        )
        .unwrap();
        let peer = [
            0xde, 0x9e, 0xdb, 0x7d, 0x7b, 0x7d, 0xc1, 0xb4, 0xd3, 0x5b, 0x61, 0xc2, 0xec, 0xe4,
            0x35, 0x37, 0x3f, 0x83, 0x43, 0xc8, 0x5b, 0x78, 0x67, 0x4d, 0xad, 0xfc, 0x7e, 0x14,
            0x6f, 0x88, 0x2b, 0x4f,
        ];
        assert_eq!(
            shared_key(&local, &peer, b"domain", b"context").unwrap(),
            [
                0x3e, 0x16, 0xf3, 0xf3, 0x01, 0x8e, 0x7e, 0x83, 0xf4, 0xf2, 0x18, 0xbf, 0xfb, 0xe0,
                0xc4, 0x2a, 0x92, 0xfb, 0x30, 0xb2, 0xf1, 0x1e, 0xa3, 0x95, 0x7a, 0xf2, 0xd0, 0xe1,
                0x32, 0xc8, 0xbe, 0xae,
            ]
        );
    }
}
