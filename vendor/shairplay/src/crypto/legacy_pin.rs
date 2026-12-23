//! Legacy AirPlay PIN pairing (`POST /pair-setup-pin`).
//!
//! Implements Apple's modified SRP-6a (RFC 5054 2048-bit group, SHA-1,
//! 40-byte two-block session key) and NIST SP 800-38D AES-128-GCM with a
//! 16-byte IV as used by iOS screen mirroring when PIN pairing is enabled.

use aes::Aes128;
use aes::cipher::{Array, BlockCipherEncrypt, KeyInit};
use num_bigint::BigUint;
use sha1::Sha1;
use sha2::{Digest, Sha512};
use subtle::ConstantTimeEq;

use crate::error::CryptoError;

/// RFC 5054 Appendix A 2048-bit SRP group modulus N (256 bytes).
const N_2048_HEX: &str = "\
AC6BDB41324A9A9BF166DE5E1389582FAF72B6651987EE07FC3192943DB56050A\
37329CBB4A099ED8193E0757767A13DD52312AB4B03310DCD7F48A9DA04FD50E8\
083969EDB767B0CF6095179A163AB3661A05FBD5FAAAE82918A9962F0B93B855F\
97993EC975EEAA80D740ADBF4FF747359D041D5C33EA71D281E446B14773BCA97\
B43A23FB801676BD207A436C6481F1D2B9078717461A5B9D32E688F8774854452\
3B524B0D57D5EA77A2775D2ECFA032CFBDBF52FB3786160279004E57AE6AF874E\
7303CE53299CCC041C7BC308D82A5698F3A8D0C38271AE35F8E9DBFBB694B5C80\
3D89F7AE435DE236D525F54759B65E372FCD68EF20FA7111F9E4AFF73";
const G_2048: u32 = 2;
const N_2048_LEN: usize = 256;
const SALT_LEN: usize = 16;
const PROOF_LEN: usize = 20;
const SESSION_KEY_LEN: usize = 40;

const PAIR_SETUP_AES_KEY_SALT: &[u8] = b"Pair-Setup-AES-Key";
const PAIR_SETUP_AES_IV_SALT: &[u8] = b"Pair-Setup-AES-IV";

/// Server-side state for the 3-stage `/pair-setup-pin` handshake.
pub(crate) struct LegacyPinSrp {
    username: String,
    n: BigUint,
    g: BigUint,
    salt: [u8; SALT_LEN],
    v: BigUint,
    b: BigUint,
    big_b: BigUint,
    session_key: Option<[u8; SESSION_KEY_LEN]>,
}

impl LegacyPinSrp {
    /// Stage 1: initialize SRP-6a challenge for `username` and `pin`.
    /// Returns `(self, server_pk_B, salt)`.
    pub(crate) fn start(username: &str, pin: &str) -> Result<(Self, Vec<u8>, [u8; SALT_LEN]), CryptoError> {
        let mut salt = [0u8; SALT_LEN];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut salt);
        // Ensure no leading zero byte so BigUint::to_bytes_be matches raw salt bytes.
        salt[0] |= 0x80;

        let mut b_bytes = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut b_bytes);
        Self::start_with_entropy(username, pin, salt, b_bytes)
    }

    fn start_with_entropy(
        username: &str,
        pin: &str,
        salt: [u8; SALT_LEN],
        b_bytes: [u8; 32],
    ) -> Result<(Self, Vec<u8>, [u8; SALT_LEN]), CryptoError> {
        let n = BigUint::parse_bytes(N_2048_HEX.as_bytes(), 16)
            .ok_or_else(|| CryptoError::PairingHandshake("invalid SRP-2048 modulus".into()))?;
        let g = BigUint::from(G_2048);

        let salt_bn = BigUint::from_bytes_be(&salt);
        let x = calculate_x(&salt_bn, username, pin.as_bytes());
        let v = g.modpow(&x, &n);
        let k = h_nn_rfc5054(&n, &n, &g);
        let b = BigUint::from_bytes_be(&b_bytes);

        let kv = (&k * &v) % &n;
        let gb = g.modpow(&b, &n);
        let big_b = (kv + gb) % &n;
        let pk_b = to_bytes_be(&big_b);

        Ok((
            Self {
                username: username.to_string(),
                n,
                g,
                salt,
                v,
                b,
                big_b,
                session_key: None,
            },
            pk_b,
            salt,
        ))
    }

    /// Stage 2: validate client public key `A` and 20-byte proof `M1`.
    /// Returns 20-byte server proof `M2` on success.
    pub(crate) fn verify_proof(
        &mut self,
        client_pk: &[u8],
        client_proof: &[u8],
    ) -> Result<[u8; PROOF_LEN], CryptoError> {
        if client_pk.is_empty() || client_pk.len() > N_2048_LEN || client_proof.len() != PROOF_LEN {
            return Err(CryptoError::PairingHandshake(
                "invalid pair-setup-pin proof payload".into(),
            ));
        }

        let big_a = BigUint::from_bytes_be(client_pk);
        if (&big_a % &self.n) == BigUint::ZERO {
            return Err(CryptoError::PairingHandshake("SRP A mod N is zero".into()));
        }

        let u = h_nn_rfc5054(&self.n, &big_a, &self.big_b);
        if u == BigUint::ZERO {
            return Err(CryptoError::PairingHandshake("SRP u is zero".into()));
        }

        let vu = self.v.modpow(&u, &self.n);
        let avu = (&big_a * &vu) % &self.n;
        let big_s = avu.modpow(&self.b, &self.n);
        let session_key = apple_session_key(&big_s);

        let salt_bn = BigUint::from_bytes_be(&self.salt);
        let expected_m1 = calculate_m1(
            &self.n,
            &self.g,
            &self.username,
            &salt_bn,
            &big_a,
            &self.big_b,
            &session_key,
        );

        if !bool::from(client_proof.ct_eq(&expected_m1)) {
            self.session_key = None;
            return Err(CryptoError::PairingVerify);
        }

        let server_m2 = calculate_m2(&big_a, &expected_m1, &session_key);
        self.session_key = Some(session_key);
        Ok(server_m2)
    }

    /// Stage 3: decrypt client Ed25519 public key and encrypt server Ed25519 public key.
    /// Returns `(client_ed25519_pk, server_epk, server_auth_tag)`.
    pub(crate) fn confirm_identity(
        &mut self,
        client_epk: &[u8; 32],
        client_tag: &[u8; 16],
        server_ed25519_pk: &[u8; 32],
    ) -> Result<([u8; 32], [u8; 32], [u8; 16]), CryptoError> {
        let session_key = self
            .session_key
            .take()
            .ok_or_else(|| CryptoError::PairingHandshake("SRP proof not verified".into()))?;

        let key = derive_sha512_16(PAIR_SETUP_AES_KEY_SALT, &session_key);
        let mut iv = derive_sha512_16(PAIR_SETUP_AES_IV_SALT, &session_key);
        iv[15] = iv[15].wrapping_add(1);

        let client_pk = aes128_gcm_decrypt_iv16(&key, &iv, client_epk, client_tag)
            .ok_or(CryptoError::PairingVerify)?;

        iv[15] = iv[15].wrapping_add(1);
        let (server_epk, server_tag) = aes128_gcm_encrypt_iv16(&key, &iv, server_ed25519_pk);

        Ok((client_pk, server_epk, server_tag))
    }
}

fn sha1_digest(data: &[u8]) -> [u8; PROOF_LEN] {
    let mut hasher = Sha1::new();
    hasher.update(data);
    hasher.finalize().into()
}

fn derive_sha512_16(salt: &[u8], session_key: &[u8; SESSION_KEY_LEN]) -> [u8; 16] {
    let mut hasher = Sha512::new();
    hasher.update(salt);
    hasher.update(session_key);
    let digest = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

fn to_bytes_be(n: &BigUint) -> Vec<u8> {
    let b = n.to_bytes_be();
    if b.is_empty() { vec![0] } else { b }
}

fn to_bytes_be_padded(n: &BigUint, len: usize) -> Vec<u8> {
    let b = n.to_bytes_be();
    if b.len() >= len {
        b
    } else {
        let mut padded = vec![0u8; len - b.len()];
        padded.extend_from_slice(&b);
        padded
    }
}

fn h_nn_rfc5054(n: &BigUint, n1: &BigUint, n2: &BigUint) -> BigUint {
    let len_n = to_bytes_be(n).len();
    let mut buf = Vec::with_capacity(len_n * 2);
    buf.extend_from_slice(&to_bytes_be_padded(n1, len_n));
    buf.extend_from_slice(&to_bytes_be_padded(n2, len_n));
    BigUint::from_bytes_be(&sha1_digest(&buf))
}

fn calculate_x(salt: &BigUint, username: &str, password: &[u8]) -> BigUint {
    let mut inner = Sha1::new();
    inner.update(username.as_bytes());
    inner.update(b":");
    inner.update(password);
    let ucp = inner.finalize();

    let mut outer = Sha1::new();
    outer.update(to_bytes_be(salt));
    outer.update(ucp);
    BigUint::from_bytes_be(&outer.finalize())
}

fn apple_session_key(big_s: &BigUint) -> [u8; SESSION_KEY_LEN] {
    let s_bytes = to_bytes_be(big_s);
    let mut out = [0u8; SESSION_KEY_LEN];

    let mut h0 = Sha1::new();
    h0.update(&s_bytes);
    h0.update([0u8, 0, 0, 0]);
    out[..20].copy_from_slice(&h0.finalize());

    let mut h1 = Sha1::new();
    h1.update(&s_bytes);
    h1.update([0u8, 0, 0, 1]);
    out[20..].copy_from_slice(&h1.finalize());

    out
}

fn calculate_m1(
    n: &BigUint,
    g: &BigUint,
    username: &str,
    salt: &BigUint,
    big_a: &BigUint,
    big_b: &BigUint,
    session_key: &[u8; SESSION_KEY_LEN],
) -> [u8; PROOF_LEN] {
    let h_n = sha1_digest(&to_bytes_be(n));
    let h_g = sha1_digest(&to_bytes_be(g));
    let mut h_xor = [0u8; PROOF_LEN];
    for i in 0..PROOF_LEN {
        h_xor[i] = h_n[i] ^ h_g[i];
    }
    let h_i = sha1_digest(username.as_bytes());

    let mut hasher = Sha1::new();
    hasher.update(h_xor);
    hasher.update(h_i);
    hasher.update(to_bytes_be(salt));
    hasher.update(to_bytes_be(big_a));
    hasher.update(to_bytes_be(big_b));
    hasher.update(session_key);
    hasher.finalize().into()
}

fn calculate_m2(
    big_a: &BigUint,
    m1: &[u8; PROOF_LEN],
    session_key: &[u8; SESSION_KEY_LEN],
) -> [u8; PROOF_LEN] {
    let mut hasher = Sha1::new();
    hasher.update(to_bytes_be(big_a));
    hasher.update(m1);
    hasher.update(session_key);
    hasher.finalize().into()
}

// --- NIST SP 800-38D AES-128-GCM with 16-byte IV (empty AAD, 32-byte payload) ---

fn aes128_block(cipher: &Aes128, input: [u8; 16]) -> [u8; 16] {
    let mut block = Array::from(input);
    cipher.encrypt_block(&mut block);
    let mut out = [0u8; 16];
    out.copy_from_slice(&block);
    out
}

/// GF(2^128) multiplication for GHASH (NIST SP 800-38D Algorithm 1).
fn gf128_mul(x: u128, y: u128) -> u128 {
    const R: u128 = 0xE100_0000_0000_0000_0000_0000_0000_0000;
    let mut z: u128 = 0;
    let mut v: u128 = y;
    for i in 0..128 {
        if (x >> (127 - i)) & 1 != 0 {
            z ^= v;
        }
        let lsb = v & 1;
        v >>= 1;
        if lsb != 0 {
            v ^= R;
        }
    }
    z
}

fn ghash(h: [u8; 16], blocks: &[[u8; 16]]) -> [u8; 16] {
    let h_int = u128::from_be_bytes(h);
    let mut y: u128 = 0;
    for block in blocks {
        y ^= u128::from_be_bytes(*block);
        y = gf128_mul(y, h_int);
    }
    y.to_be_bytes()
}

fn inc32(counter: [u8; 16]) -> [u8; 16] {
    let mut out = counter;
    let c = u32::from_be_bytes([out[12], out[13], out[14], out[15]]).wrapping_add(1);
    out[12..16].copy_from_slice(&c.to_be_bytes());
    out
}

fn j0_from_iv16(h: [u8; 16], iv: &[u8; 16]) -> [u8; 16] {
    let mut len_block = [0u8; 16];
    len_block[8..16].copy_from_slice(&(128u64).to_be_bytes());
    ghash(h, &[*iv, len_block])
}

fn gctr32(cipher: &Aes128, icb: [u8; 16], input: &[u8; 32]) -> [u8; 32] {
    let s0 = aes128_block(cipher, icb);
    let s1 = aes128_block(cipher, inc32(icb));
    let mut out = [0u8; 32];
    for i in 0..16 {
        out[i] = input[i] ^ s0[i];
        out[16 + i] = input[16 + i] ^ s1[i];
    }
    out
}

fn gcm_tag32(cipher: &Aes128, h: [u8; 16], j0: [u8; 16], ciphertext: &[u8; 32]) -> [u8; 16] {
    let mut c0 = [0u8; 16];
    let mut c1 = [0u8; 16];
    c0.copy_from_slice(&ciphertext[..16]);
    c1.copy_from_slice(&ciphertext[16..]);
    let mut len_block = [0u8; 16];
    len_block[8..16].copy_from_slice(&(256u64).to_be_bytes());
    let s = ghash(h, &[c0, c1, len_block]);
    let ej0 = aes128_block(cipher, j0);
    let mut tag = [0u8; 16];
    for i in 0..16 {
        tag[i] = s[i] ^ ej0[i];
    }
    tag
}

/// Encrypt 32 bytes with AES-128-GCM using a 16-byte IV and empty AAD.
pub(crate) fn aes128_gcm_encrypt_iv16(
    key: &[u8; 16],
    iv: &[u8; 16],
    plaintext: &[u8; 32],
) -> ([u8; 32], [u8; 16]) {
    let cipher = Aes128::new(key.into());
    let h = aes128_block(&cipher, [0u8; 16]);
    let j0 = j0_from_iv16(h, iv);
    let ciphertext = gctr32(&cipher, inc32(j0), plaintext);
    let tag = gcm_tag32(&cipher, h, j0, &ciphertext);
    (ciphertext, tag)
}

/// Decrypt 32 bytes with AES-128-GCM using a 16-byte IV and empty AAD.
pub(crate) fn aes128_gcm_decrypt_iv16(
    key: &[u8; 16],
    iv: &[u8; 16],
    ciphertext: &[u8; 32],
    tag: &[u8; 16],
) -> Option<[u8; 32]> {
    let cipher = Aes128::new(key.into());
    let h = aes128_block(&cipher, [0u8; 16]);
    let j0 = j0_from_iv16(h, iv);
    let expected = gcm_tag32(&cipher, h, j0, ciphertext);
    if !bool::from(expected.ct_eq(tag)) {
        return None;
    }
    Some(gctr32(&cipher, inc32(j0), ciphertext))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes128_gcm_iv16_matches_openssl_reference_vector() {
        let key: [u8; 16] = hex::decode("00112233445566778899aabbccddeeff")
            .unwrap()
            .try_into()
            .unwrap();
        let iv: [u8; 16] = hex::decode("0102030405060708090a0b0c0d0e0f10")
            .unwrap()
            .try_into()
            .unwrap();
        let pt: [u8; 32] =
            hex::decode("a0a1a2a3a4a5a6a7a8a9aaabacadaeafb0b1b2b3b4b5b6b7b8b9babbbcbdbebf")
                .unwrap()
                .try_into()
                .unwrap();
        let want_ct: [u8; 32] =
            hex::decode("1c94b9c7d53921a9e37a02c163f7e2093b066e3782409c5209db8758a0e733e8")
                .unwrap()
                .try_into()
                .unwrap();
        let want_tag: [u8; 16] = hex::decode("7c34b44a2ee24473fc8e73bdfb0015aa")
            .unwrap()
            .try_into()
            .unwrap();

        let (ct, tag) = aes128_gcm_encrypt_iv16(&key, &iv, &pt);
        assert_eq!(ct, want_ct);
        assert_eq!(tag, want_tag);

        let dec = aes128_gcm_decrypt_iv16(&key, &iv, &ct, &tag).unwrap();
        assert_eq!(dec, pt);

        let mut bad_tag = tag;
        bad_tag[0] ^= 1;
        assert!(aes128_gcm_decrypt_iv16(&key, &iv, &ct, &bad_tag).is_none());
    }

    #[test]
    fn legacy_pin_srp_three_stage_roundtrip() {
        let username = "AA11BB22CC33";
        let pin = "4829";
        let (mut server, pk_b, salt) = LegacyPinSrp::start(username, pin).unwrap();

        // Simulate an Apple iPhone client running SRP-6a (2048-bit, SHA-1, APPLE_VARIANT)
        let n = BigUint::parse_bytes(N_2048_HEX.as_bytes(), 16).unwrap();
        let g = BigUint::from(G_2048);
        let a_bytes = [0x42u8; 32];
        let a = BigUint::from_bytes_be(&a_bytes);
        let big_a = g.modpow(&a, &n);
        let big_b = BigUint::from_bytes_be(&pk_b);
        let salt_bn = BigUint::from_bytes_be(&salt);

        let k = h_nn_rfc5054(&n, &n, &g);
        let u = h_nn_rfc5054(&n, &big_a, &big_b);
        let x = calculate_x(&salt_bn, username, pin.as_bytes());
        let gx = g.modpow(&x, &n);
        let kgx = (&k * &gx) % &n;
        let base = (&big_b + &n - &kgx) % &n;
        let big_s = base.modpow(&(&a + &u * &x), &n);
        let client_k = apple_session_key(&big_s);

        let client_m1 = calculate_m1(&n, &g, username, &salt_bn, &big_a, &big_b, &client_k);
        let expected_m2 = calculate_m2(&big_a, &client_m1, &client_k);

        // Wrong proof must be rejected
        let mut wrong_m1 = client_m1;
        wrong_m1[0] ^= 0xFF;
        assert!(server.verify_proof(&to_bytes_be(&big_a), &wrong_m1).is_err());

        // Correct proof succeeds and matches server M2
        let server_m2 = server.verify_proof(&to_bytes_be(&big_a), &client_m1).unwrap();
        assert_eq!(server_m2, expected_m2);

        // Stage 3: client encrypts its Ed25519 PK with AES-128-GCM (16-byte IV)
        let aes_key = derive_sha512_16(PAIR_SETUP_AES_KEY_SALT, &client_k);
        let mut aes_iv = derive_sha512_16(PAIR_SETUP_AES_IV_SALT, &client_k);
        aes_iv[15] = aes_iv[15].wrapping_add(1);

        let client_ed_pk = [0x11u8; 32];
        let server_ed_pk = [0x99u8; 32];
        let (client_epk, client_tag) = aes128_gcm_encrypt_iv16(&aes_key, &aes_iv, &client_ed_pk);

        let (recovered_client_pk, server_epk, server_tag) = server
            .confirm_identity(&client_epk, &client_tag, &server_ed_pk)
            .unwrap();
        assert_eq!(recovered_client_pk, client_ed_pk);

        // Client decrypts server Ed25519 PK using incremented IV
        aes_iv[15] = aes_iv[15].wrapping_add(1);
        let recovered_server_pk =
            aes128_gcm_decrypt_iv16(&aes_key, &aes_iv, &server_epk, &server_tag).unwrap();
        assert_eq!(recovered_server_pk, server_ed_pk);
    }
}
