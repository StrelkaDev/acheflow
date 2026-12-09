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
    hkdf.add_hkdf_info(domain)?;
    hkdf.add_hkdf_info(context)?;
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
