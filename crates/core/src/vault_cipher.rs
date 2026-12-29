//! AES-256-GCM envelope encryption for the hosted BYO API key vault (Story 60.3).
//!
//! Each row's ciphertext is bound to its identity fields via authenticated
//! additional data (AAD):
//!   `b"v1\x00" ++ row_id(16B) ++ org_id(16B) ++ project_or_zero(16B) ++ provider_len(1B) ++ provider`
//!
//! Copying ciphertext to a different row, org, project, or provider will
//! cause decryption to fail because the AAD won't match.
//!
//! # Environment variable
//!
//! `ANSEO_PROVIDER_KEY_MASTER_KEY` must be the standard base64 encoding
//! (no padding required) of exactly 32 random bytes.

use aes_gcm::aead::{Aead, KeyInit, OsRng};
use aes_gcm::{AeadCore, Aes256Gcm, Key, Nonce};
use base64::Engine as _;
use uuid::Uuid;

pub const MASTER_KEY_ENV: &str = "ANSEO_PROVIDER_KEY_MASTER_KEY";

/// Errors from the vault cipher layer.
#[derive(Debug, thiserror::Error)]
pub enum VaultCipherError {
    #[error("ANSEO_PROVIDER_KEY_MASTER_KEY is not set")]
    MasterKeyMissing,
    #[error("ANSEO_PROVIDER_KEY_MASTER_KEY is not valid base64")]
    MasterKeyInvalidBase64,
    #[error("ANSEO_PROVIDER_KEY_MASTER_KEY must be exactly 32 bytes after decoding")]
    MasterKeyWrongLength,
    #[error("encryption failed")]
    EncryptFailed,
    #[error("decryption failed (ciphertext tampered, wrong key, or wrong AAD)")]
    DecryptFailed,
    #[error("nonce is not 12 bytes")]
    InvalidNonce,
}

/// Read and validate `ANSEO_PROVIDER_KEY_MASTER_KEY` from the environment.
/// Returns the 32-byte key on success.
pub fn master_key_from_env() -> Result<[u8; 32], VaultCipherError> {
    let raw = std::env::var(MASTER_KEY_ENV).map_err(|_| VaultCipherError::MasterKeyMissing)?;
    let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(raw.trim())
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(raw.trim()))
        .map_err(|_| VaultCipherError::MasterKeyInvalidBase64)?;
    if bytes.len() != 32 {
        return Err(VaultCipherError::MasterKeyWrongLength);
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Ok(key)
}

/// Build the AAD bound to this row's identity.
///
/// Layout (all fixed-width for unambiguous parsing):
///   - 3 bytes  — version prefix `b"v1\x00"`
///   - 16 bytes — row `id` (UUID as bytes)
///   - 16 bytes — `org_id` (UUID as bytes)
///   - 16 bytes — `project_id` bytes, or 16 zero bytes for org-wide keys
///   - 1 byte   — `provider` length (u8, provider names are ≤11 chars)
///   - N bytes  — `provider` utf-8
fn build_aad(row_id: Uuid, org_id: Uuid, project_id: Option<Uuid>, provider: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(3 + 16 + 16 + 16 + 1 + provider.len());
    aad.extend_from_slice(b"v1\x00");
    aad.extend_from_slice(row_id.as_bytes());
    aad.extend_from_slice(org_id.as_bytes());
    match project_id {
        Some(p) => aad.extend_from_slice(p.as_bytes()),
        None => aad.extend_from_slice(&[0u8; 16]),
    }
    aad.push(provider.len() as u8);
    aad.extend_from_slice(provider.as_bytes());
    aad
}

/// Encrypt `plaintext` for the given row identity using `master_key`.
///
/// Returns `(ciphertext_with_tag, nonce_12_bytes)`.
pub fn encrypt_key(
    master_key: &[u8; 32],
    row_id: Uuid,
    org_id: Uuid,
    project_id: Option<Uuid>,
    provider: &str,
    plaintext: &[u8],
) -> Result<(Vec<u8>, [u8; 12]), VaultCipherError> {
    let key = Key::<Aes256Gcm>::from_slice(master_key);
    let cipher = Aes256Gcm::new(key);
    let nonce_gen = Aes256Gcm::generate_nonce(&mut OsRng);
    let aad = build_aad(row_id, org_id, project_id, provider);
    let payload = aes_gcm::aead::Payload {
        msg: plaintext,
        aad: &aad,
    };
    let ct = cipher
        .encrypt(&nonce_gen, payload)
        .map_err(|_| VaultCipherError::EncryptFailed)?;
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes.copy_from_slice(&nonce_gen);
    Ok((ct, nonce_bytes))
}

/// Decrypt `ciphertext` (with appended GCM tag) for the given row identity.
///
/// Fails if the master key, AAD, or ciphertext has been tampered with.
pub fn decrypt_key(
    master_key: &[u8; 32],
    row_id: Uuid,
    org_id: Uuid,
    project_id: Option<Uuid>,
    provider: &str,
    ciphertext: &[u8],
    nonce_bytes: &[u8],
) -> Result<Vec<u8>, VaultCipherError> {
    if nonce_bytes.len() != 12 {
        return Err(VaultCipherError::InvalidNonce);
    }
    let key = Key::<Aes256Gcm>::from_slice(master_key);
    let cipher = Aes256Gcm::new(key);
    let nonce = Nonce::from_slice(nonce_bytes);
    let aad = build_aad(row_id, org_id, project_id, provider);
    let payload = aes_gcm::aead::Payload {
        msg: ciphertext,
        aad: &aad,
    };
    cipher
        .decrypt(nonce, payload)
        .map_err(|_| VaultCipherError::DecryptFailed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key() -> [u8; 32] {
        [0x42u8; 32]
    }

    #[test]
    fn round_trip() {
        let master = test_key();
        let row_id = Uuid::new_v4();
        let org_id = Uuid::new_v4();
        let project_id = Some(Uuid::new_v4());
        let provider = "openai";
        let plaintext = b"sk-test-secret-key-1234";

        let (ct, nonce) =
            encrypt_key(&master, row_id, org_id, project_id, provider, plaintext).unwrap();
        let pt = decrypt_key(&master, row_id, org_id, project_id, provider, &ct, &nonce).unwrap();
        assert_eq!(pt, plaintext);
    }

    #[test]
    fn same_plaintext_different_nonces() {
        let master = test_key();
        let row_id = Uuid::new_v4();
        let org_id = Uuid::new_v4();
        let provider = "anthropic";
        let plaintext = b"secret";

        let (ct1, n1) = encrypt_key(&master, row_id, org_id, None, provider, plaintext).unwrap();
        let (ct2, n2) = encrypt_key(&master, row_id, org_id, None, provider, plaintext).unwrap();

        assert_ne!(n1, n2, "nonces must be fresh each time");
        assert_ne!(ct1, ct2, "ciphertexts must differ with different nonces");

        let pt1 = decrypt_key(&master, row_id, org_id, None, provider, &ct1, &n1).unwrap();
        let pt2 = decrypt_key(&master, row_id, org_id, None, provider, &ct2, &n2).unwrap();
        assert_eq!(pt1, plaintext);
        assert_eq!(pt2, plaintext);
    }

    #[test]
    fn wrong_org_fails_decryption() {
        let master = test_key();
        let row_id = Uuid::new_v4();
        let org_id = Uuid::new_v4();
        let wrong_org = Uuid::new_v4();
        let provider = "openai";
        let plaintext = b"secret";

        let (ct, nonce) = encrypt_key(&master, row_id, org_id, None, provider, plaintext).unwrap();
        let result = decrypt_key(&master, row_id, wrong_org, None, provider, &ct, &nonce);
        assert!(result.is_err(), "must fail with wrong org_id");
    }

    #[test]
    fn wrong_provider_fails_decryption() {
        let master = test_key();
        let row_id = Uuid::new_v4();
        let org_id = Uuid::new_v4();
        let plaintext = b"secret";

        let (ct, nonce) = encrypt_key(&master, row_id, org_id, None, "openai", plaintext).unwrap();
        let result = decrypt_key(&master, row_id, org_id, None, "anthropic", &ct, &nonce);
        assert!(result.is_err(), "must fail with wrong provider");
    }

    #[test]
    fn tampered_ciphertext_fails() {
        let master = test_key();
        let row_id = Uuid::new_v4();
        let org_id = Uuid::new_v4();
        let plaintext = b"secret";

        let (mut ct, nonce) =
            encrypt_key(&master, row_id, org_id, None, "openai", plaintext).unwrap();
        ct[0] ^= 0xFF;
        let result = decrypt_key(&master, row_id, org_id, None, "openai", &ct, &nonce);
        assert!(result.is_err());
    }

    #[test]
    fn master_key_from_env_valid() {
        let key = [0xABu8; 32];
        let encoded = base64::engine::general_purpose::STANDARD.encode(key);
        std::env::set_var(MASTER_KEY_ENV, &encoded);
        let result = master_key_from_env();
        std::env::remove_var(MASTER_KEY_ENV);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), key);
    }

    #[test]
    fn master_key_from_env_missing() {
        std::env::remove_var(MASTER_KEY_ENV);
        assert!(matches!(
            master_key_from_env(),
            Err(VaultCipherError::MasterKeyMissing)
        ));
    }
}
