use crate::network::server::Request;
use base64::Engine;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{key_bytes, lan_admin_enabled, LAN_SUBNET};
use crate::utils::crypto::decrypt_payload;

#[derive(Deserialize)]
pub struct AdminBody {
    pub payload: String,
}

pub fn parse_admin_payload(req: &Request) -> Result<String, (u16, Vec<u8>)> {
    // LAN administration is enabled by default. Set LIBREFI_ADMIN_LAN=false
    // to restore the original restriction for requests from the 10.0.x.x LAN.
    if req.ip.starts_with(LAN_SUBNET) && !lan_admin_enabled() {
        return Err((
            403,
            b"{\"error\":\"Admin access denied from LAN\"}".to_vec(),
        ));
    }

    // Extract payload from query string or request body.
    let payload_str = if req.body.is_empty() && !req.query.is_empty() {
        let mut found = String::new();

        for param in req.query.split('&') {
            if param.starts_with("payload=") {
                found = param["payload=".len()..].to_string();
                break;
            }
        }

        if found.is_empty() {
            return Err((
                400,
                b"{\"error\":\"Missing payload in body or query\"}".to_vec(),
            ));
        }

        found
            .replace("%2B", "+")
            .replace("%2F", "/")
            .replace("%3D", "=")
    } else {
        let body_str = match String::from_utf8(req.body.clone()) {
            Ok(s) => s,
            Err(_) => {
                return Err((
                    400,
                    b"{\"error\":\"Body is not valid UTF-8\"}".to_vec(),
                ));
            }
        };

        let admin_body: AdminBody = match serde_json::from_str(&body_str) {
            Ok(b) => b,
            Err(e) => {
                return Err((
                    400,
                    format!(
                        "{{\"error\":\"Expected {{\\\"payload\\\":\\\"...\\\"}}: {}\"}}",
                        e
                    )
                    .into_bytes(),
                ));
            }
        };

        admin_body.payload
    };

    // Decode Base64 payload.
    let encrypted = match base64::engine::general_purpose::STANDARD.decode(&payload_str) {
        Ok(b) => b,
        Err(e) => {
            return Err((
                400,
                format!("{{\"error\":\"Base64 decode failed: {}\"}}", e).into_bytes(),
            ));
        }
    };

    // Hash the decoded ciphertext so browser and server byte handling can be compared safely.
    let payload_digest = Sha256::digest(&encrypted);
    let payload_fingerprint: String = payload_digest
        .iter()
        .map(|byte| format!("{:02x}", byte))
        .collect();

    // Fingerprint the key actually read by this server process for local diagnostics.
    let admin_key = key_bytes();
    let key_digest = Sha256::digest(admin_key);
    let key_fingerprint: String = key_digest
        .iter()
        .map(|byte| format!("{:02x}", byte))
        .collect();

    // Decrypt and authenticate the admin payload.
    match decrypt_payload(&encrypted, &admin_key) {
        Ok(j) => Ok(j),
        Err(error) => {
            eprintln!(
                "[ADMIN AUTH] AES-GCM payload decryption failed (decoded bytes: {}, payload SHA-256: {}, runtime key SHA-256: {}): {}",
                encrypted.len(),
                payload_fingerprint,
                key_fingerprint,
                error
            );
            Err((401, b"{\"error\":\"Unauthorized\"}".to_vec()))
        }
    }
}
