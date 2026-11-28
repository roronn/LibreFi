use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Key, Nonce,
};

/// Encrypts UTF-8 plaintext as [12-byte nonce + AES-256-GCM ciphertext].
pub fn encrypt_payload(plaintext: &str, secret_key: &[u8; 32]) -> Result<Vec<u8>, String> {
    let key = Key::<Aes256Gcm>::from_slice(secret_key);
    let cipher = Aes256Gcm::new(key);

    let mut nonce_bytes = [0u8; 12];
    rand::rngs::OsRng
        .try_fill_bytes(&mut nonce_bytes)
        .map_err(|e| format!("Secure nonce generation failed: {}", e))?;

    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_bytes())
        .map_err(|_| "Payload encryption failed".to_string())?;

    let mut output = Vec::with_capacity(nonce_bytes.len() + ciphertext.len());
    output.extend_from_slice(&nonce_bytes);
    output.extend_from_slice(&ciphertext);
    Ok(output)
}

/// Decrypts a byte vector containing [Nonce + Ciphertext] back into a String
pub fn decrypt_payload(encrypted_data: &[u8], secret_key: &[u8; 32]) -> Result<String, String> {
    if encrypted_data.len() < 12 {
        return Err("Data too short to contain nonce".to_string());
    }

    let key = Key::<Aes256Gcm>::from_slice(secret_key);
    let cipher = Aes256Gcm::new(key);

    // Split the data back into Nonce and Ciphertext
    let (nonce_bytes, ciphertext) = encrypted_data.split_at(12);
    let nonce = Nonce::from_slice(nonce_bytes);

    // Decrypt the payload
    let plaintext_bytes = cipher
        .decrypt(nonce, ciphertext)
        .map_err(|e| format!("Decryption failed: {}", e))?;

    // Convert bytes back to a UTF-8 String
    String::from_utf8(plaintext_bytes)
        .map_err(|e| format!("Invalid UTF-8 in decrypted data: {}", e))
}

// Multi-vendo WebSocket authentication helpers.

use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Generates a cryptographically secure 32-byte challenge.
pub fn generate_vendo_challenge() -> Result<[u8; 32], String> {
    let mut challenge = [0u8; 32];
    rand::rngs::OsRng
        .try_fill_bytes(&mut challenge)
        .map_err(|e| format!("Secure challenge generation failed: {}", e))?;
    Ok(challenge)
}

/// Calculates the device's HMAC-SHA256 authentication proof.
pub fn vendo_auth_proof(
    verifier: &[u8; 32],
    vendo_id: &str,
    challenge: &[u8; 32],
) -> Result<[u8; 32], String> {
    let id_len = u32::try_from(vendo_id.len())
        .map_err(|_| "Vendo ID is too long".to_string())?;

    let mut mac = <HmacSha256 as hmac::digest::KeyInit>::new_from_slice(verifier)
        .map_err(|_| "Invalid authentication verifier".to_string())?;

    mac.update(b"LibreFi/vendo-auth/v1");
    mac.update(&id_len.to_be_bytes());
    mac.update(vendo_id.as_bytes());
    mac.update(challenge);

    let result = mac.finalize().into_bytes();
    let mut proof = [0u8; 32];
    proof.copy_from_slice(&result);
    Ok(proof)
}

/// Verifies a device proof without a normal string comparison.
pub fn verify_vendo_auth_proof(
    verifier: &[u8; 32],
    vendo_id: &str,
    challenge: &[u8; 32],
    proof: &[u8],
) -> bool {
    let Ok(id_len) = u32::try_from(vendo_id.len()) else {
        return false;
    };

    let Ok(mut mac) = <HmacSha256 as hmac::digest::KeyInit>::new_from_slice(verifier) else {
        return false;
    };

    mac.update(b"LibreFi/vendo-auth/v1");
    mac.update(&id_len.to_be_bytes());
    mac.update(vendo_id.as_bytes());
    mac.update(challenge);

    mac.verify_slice(proof).is_ok()
}

/// Derives a separate AES-256-GCM key for this device connection.
pub fn derive_vendo_session_key(
    verifier: &[u8; 32],
    vendo_id: &str,
    challenge: &[u8; 32],
) -> Result<[u8; 32], String> {
    let id_len = u32::try_from(vendo_id.len())
        .map_err(|_| "Vendo ID is too long".to_string())?;

    let mut mac = <HmacSha256 as hmac::digest::KeyInit>::new_from_slice(verifier)
        .map_err(|_| "Invalid authentication verifier".to_string())?;

    mac.update(b"LibreFi/vendo-session/v1");
    mac.update(&id_len.to_be_bytes());
    mac.update(vendo_id.as_bytes());
    mac.update(challenge);

    let result = mac.finalize().into_bytes();
    let mut key = [0u8; 32];
    key.copy_from_slice(&result);
    Ok(key)
}

// Tests for multi-vendo authentication and session-key derivation.
#[cfg(test)]
mod vendo_crypto_tests {
    use super::*;

    #[test]
    fn browser_generated_admin_payload_decrypts_with_runtime_key() {
        use base64::Engine as _;
        use sha2::Digest as _;

        // One-off interoperability diagnostic. The key is read only from the
        // local environment and is never printed or embedded in the source.
        let secret = std::env::var("LIBREFI_KEY")
            .expect("Set LIBREFI_KEY in this PowerShell session before running this test");
        assert!(secret.len() >= 16, "LIBREFI_KEY must be at least 16 bytes");

        let mut key = [0u8; 32];
        let source = secret.as_bytes();
        let length = source.len().min(32);
        key[..length].copy_from_slice(&source[..length]);

        let key_digest = Sha256::digest(key);
        let key_fingerprint: String = key_digest
            .iter()
            .map(|byte| format!("{:02x}", byte))
            .collect();

        let payload = "QadoD1xMFzMFQ3RDXOknL0sihBDTxt8x/oJfuYBkLvTy88UW";
        let encrypted = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .expect("Browser payload must be valid Base64");

        eprintln!("[AES INTEROP TEST] runtime key SHA-256: {}", key_fingerprint);
        assert_eq!(encrypted.len(), 36, "Unexpected encrypted payload length");
        assert_eq!(
            decrypt_payload(&encrypted, &key).expect("Rust AES-GCM must decrypt browser payload"),
            r#"{"id":1}"#
        );
    }

    #[test]
    fn encrypted_payload_round_trips_and_rejects_tampering() {
        let key = [0x5au8; 32];
        let plaintext = r#"{"type":"PAYMENT","amount":5}"#;

        let encrypted = encrypt_payload(plaintext, &key).unwrap();
        assert_eq!(decrypt_payload(&encrypted, &key).unwrap(), plaintext);

        let mut tampered = encrypted;
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert!(decrypt_payload(&tampered, &key).is_err());
    }

    #[test]
    fn valid_authentication_proof_is_accepted() {
        let verifier = [7u8; 32];
        let challenge = [9u8; 32];

        let proof = vendo_auth_proof(&verifier, "vendo-001", &challenge).unwrap();

        assert!(verify_vendo_auth_proof(
            &verifier,
            "vendo-001",
            &challenge,
            &proof
        ));
    }

    #[test]
    fn invalid_authentication_proofs_are_rejected() {
        let verifier = [7u8; 32];
        let wrong_verifier = [8u8; 32];
        let challenge = [9u8; 32];
        let proof = vendo_auth_proof(&verifier, "vendo-001", &challenge).unwrap();

        assert!(!verify_vendo_auth_proof(
            &verifier,
            "vendo-002",
            &challenge,
            &proof
        ));

        assert!(!verify_vendo_auth_proof(
            &wrong_verifier,
            "vendo-001",
            &challenge,
            &proof
        ));

        let wrong_challenge = [10u8; 32];
        assert!(!verify_vendo_auth_proof(
            &verifier,
            "vendo-001",
            &wrong_challenge,
            &proof
        ));

        assert!(!verify_vendo_auth_proof(
            &verifier,
            "vendo-001",
            &challenge,
            &[0u8; 31]
        ));
    }

    #[test]
    fn session_key_is_stable_for_same_connection_inputs() {
        let verifier = [7u8; 32];
        let challenge = [9u8; 32];

        let first = derive_vendo_session_key(
            &verifier,
            "vendo-001",
            &challenge
        ).unwrap();

        let second = derive_vendo_session_key(
            &verifier,
            "vendo-001",
            &challenge
        ).unwrap();

        assert_eq!(first, second);
    }

    #[test]
    fn session_key_changes_when_connection_inputs_change() {
        let verifier = [7u8; 32];
        let challenge = [9u8; 32];

        let original = derive_vendo_session_key(
            &verifier,
            "vendo-001",
            &challenge
        ).unwrap();

        let changed_challenge = derive_vendo_session_key(
            &verifier,
            "vendo-001",
            &[10u8; 32]
        ).unwrap();

        let changed_vendo = derive_vendo_session_key(
            &verifier,
            "vendo-002",
            &challenge
        ).unwrap();

        assert_ne!(original, changed_challenge);
        assert_ne!(original, changed_vendo);
        assert_ne!(original, verifier);
    }

    #[test]
    fn session_key_is_not_the_authentication_proof() {
        let verifier = [7u8; 32];
        let challenge = [9u8; 32];

        let proof = vendo_auth_proof(
            &verifier,
            "vendo-001",
            &challenge
        ).unwrap();

        let session_key = derive_vendo_session_key(
            &verifier,
            "vendo-001",
            &challenge
        ).unwrap();

        assert_ne!(proof, session_key);
    }

    #[test]
    fn generated_challenges_are_32_bytes_and_fresh() {
        let first = generate_vendo_challenge().unwrap();
        let second = generate_vendo_challenge().unwrap();

        assert_eq!(first.len(), 32);
        assert_eq!(second.len(), 32);
        assert_ne!(first, second);
    }
}
