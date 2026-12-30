use ed25519_dalek::{Signature, VerifyingKey};
use redb::{ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use crate::utils::db::{
    BROWSER_TOKENS_TABLE, CONFIG_TABLE, CUSTOMERS_TABLE, Customer, SESSIONS_TABLE, VOUCHERS_TABLE,
    Voucher, current_timestamp, generate_browser_token, generate_secure_id, get_db,
    hash_recovery_token,
};

const CHALLENGE_TTL_SECONDS: u64 = 60;

pub const CUSTOMER_DEVICE_KEYS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("customer_device_keys");
pub const CUSTOMER_AUTH_CHALLENGES_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("customer_auth_challenges");
pub const CUSTOMER_BROWSER_DEVICE_KEYS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("customer_browser_device_keys");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CustomerDeviceKey {
    pub(crate) key_hash: String,
    pub(crate) session_id: String,
    pub(crate) public_key: String,
    pub(crate) created_at: u64,
    pub(crate) revoked_at: Option<u64>,
    #[serde(default)]
    pub(crate) last_ip: Option<String>,
    #[serde(default)]
    pub(crate) last_mac: Option<String>,
    // Legacy keys without this field remain distinct by falling back to key_hash.
    #[serde(default)]
    pub(crate) logical_device_id: Option<String>,
}

fn logical_device_identity(record: &CustomerDeviceKey) -> String {
    record
        .logical_device_id
        .clone()
        .unwrap_or_else(|| record.key_hash.clone())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CustomerAuthChallenge {
    challenge_id: String,
    challenge: String,
    purpose: String,
    session_id: String,
    key_hash: String,
    created_at: u64,
    expires_at: u64,
    used_at: Option<u64>,
    #[serde(default)]
    voucher_code_hash: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CustomerAuthResult {
    pub session_id: String,
    pub browser_token: Option<String>,
}

fn is_empty_provisional_session(
    write_txn: &redb::WriteTransaction,
    session_id: &str,
) -> Result<bool, String> {
    let session_json = {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        sessions
            .get(session_id)
            .map_err(|error| error.to_string())?
            .map(|value| value.value().to_string())
    };
    let Some(session_json) = session_json else {
        return Ok(false);
    };
    let session: crate::utils::db::Session =
        serde_json::from_str(&session_json).map_err(|error| error.to_string())?;

    // /api/init creates an empty, unnamed session before a customer redeems
    // a voucher. A proven device key may move from that placeholder only;
    // any session carrying customer identity, voucher history, or credit
    // remains protected from cross-session reassignment.
    // Session creation assigns a customer record even to a brand-new,
    // empty /api/init placeholder. Accept that generated association only
    // while it still points back to this same provisional session.
    let customer_association_is_valid = if let Some(customer_id) = session.customer_id.as_deref() {
        let customers = write_txn
            .open_table(CUSTOMERS_TABLE)
            .map_err(|error| error.to_string())?;
        let customer_json = customers
            .get(customer_id)
            .map_err(|error| error.to_string())?
            .map(|value| value.value().to_string());
        drop(customers);
        match customer_json {
            Some(encoded) => {
                let customer: Customer =
                    serde_json::from_str(&encoded).map_err(|error| error.to_string())?;
                customer.customer_id == customer_id && customer.active_session_id == session_id
            }
            None => false,
        }
    } else {
        true
    };

    Ok(customer_association_is_valid
        && session.name.trim().is_empty()
        && session.remaining_seconds == 0
        && session.credits.is_empty()
        && session.recovery_voucher_code.is_none()
        && session.session_voucher_reference.is_none()
        && session.expired_at.is_none()
        && !session.paused)
}

fn max_devices_for_session(
    write_txn: &redb::WriteTransaction,
    session_id: &str,
) -> Result<u64, String> {
    let session_json = {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        sessions
            .get(session_id)
            .map_err(|error| error.to_string())?
            .map(|value| value.value().to_string())
    };
    let Some(session_json) = session_json else {
        return Ok(1);
    };
    let session: crate::utils::db::Session =
        serde_json::from_str(&session_json).map_err(|error| error.to_string())?;
    let Some(code) = session.recovery_voucher_code else {
        return Ok(1);
    };

    let voucher_json = {
        let vouchers = write_txn
            .open_table(VOUCHERS_TABLE)
            .map_err(|error| error.to_string())?;
        vouchers
            .get(code.as_str())
            .map_err(|error| error.to_string())?
            .map(|value| value.value().to_string())
    };
    let Some(voucher_json) = voucher_json else {
        return Ok(1);
    };
    let voucher: Voucher =
        serde_json::from_str(&voucher_json).map_err(|error| error.to_string())?;
    if voucher.used && voucher.session_id.as_deref() == Some(session_id) {
        Ok(voucher.max_devices.max(1))
    } else {
        Ok(1)
    }
}

fn decode_hex<const N: usize>(value: &str) -> Result<[u8; N], String> {
    if value.len() != N * 2 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Invalid hexadecimal value".to_string());
    }

    let mut output = [0u8; N];
    for (index, pair) in value.as_bytes().chunks_exact(2).enumerate() {
        let pair = std::str::from_utf8(pair).map_err(|error| error.to_string())?;
        output[index] = u8::from_str_radix(pair, 16).map_err(|error| error.to_string())?;
    }
    Ok(output)
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        write!(&mut output, "{byte:02x}").unwrap();
    }
    output
}

fn valid_browser_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

// Test-only MAC override for exercising the real MAC-matching path without
// depending on the CI runner's ARP table.
#[cfg(test)]
thread_local! {
    static TEST_CLIENT_MAC: std::cell::RefCell<Option<(String, String)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn set_test_client_mac(client_ip: &str, mac: Option<&str>) {
    TEST_CLIENT_MAC.with(|value| {
        *value.borrow_mut() = mac.map(|mac| (client_ip.to_string(), mac.to_ascii_lowercase()));
    });
}

/// Resolve the current IPv4 neighbor entry when the gateway has one. A missing
/// or incomplete ARP entry is deliberately non-fatal; it must never prevent
/// customer registration or reconnection.
fn current_client_mac(client_ip: Option<&str>) -> Option<String> {
    #[cfg(test)]
    if let Some(ip) = client_ip {
        if let Some(mac) = TEST_CLIENT_MAC.with(|value| {
            value
                .borrow()
                .as_ref()
                .and_then(|(test_ip, mac)| (test_ip == ip).then(|| mac.clone()))
        }) {
            return Some(mac);
        }
    }

    let ip = client_ip?.parse::<std::net::Ipv4Addr>().ok()?.to_string();
    let mac = crate::utils::get_mac_from_ip::get_mac_from_ip(&ip)?
        .replace('-', ":")
        .to_ascii_lowercase();
    let octets: Vec<&str> = mac.split(':').collect();
    (octets.len() == 6
        && octets
            .iter()
            .all(|octet| octet.len() == 2 && octet.bytes().all(|byte| byte.is_ascii_hexdigit())))
    .then_some(mac)
}

fn enforce_join_rate_limit(client_ip: Option<&str>) -> Result<(), String> {
    let ip = client_ip
        .and_then(|value| value.parse::<std::net::Ipv4Addr>().ok())
        .ok_or_else(|| "Customer network address could not be verified".to_string())?;
    let key = format!("customer_join_attempt:{}", ip);
    let now = current_timestamp();
    let db = get_db();
    let txn = db.begin_write().map_err(|error| error.to_string())?;
    let (count, last_at) = {
        let config = txn
            .open_table(CONFIG_TABLE)
            .map_err(|error| error.to_string())?;
        config
            .get(key.as_str())
            .map_err(|error| error.to_string())?
            .map(|value| {
                let parts: Vec<&str> = value.value().splitn(2, ':').collect();
                if parts.len() == 2 {
                    (
                        parts[0].parse::<u32>().unwrap_or(0),
                        parts[1].parse::<u64>().unwrap_or(0),
                    )
                } else {
                    (0, 0)
                }
            })
            .unwrap_or((0, 0))
    };
    let elapsed = now.saturating_sub(last_at);
    if count >= 10 && elapsed < 7 {
        let remaining = 7_u64.saturating_sub(elapsed).max(1);
        return Err(format!(
            "Too many device-join attempts. Try again in {remaining} seconds."
        ));
    }
    let next_count = if elapsed >= 7 {
        1
    } else {
        count.saturating_add(1)
    };
    {
        let mut config = txn
            .open_table(CONFIG_TABLE)
            .map_err(|error| error.to_string())?;
        config
            .insert(key.as_str(), format!("{next_count}:{now}").as_str())
            .map_err(|error| error.to_string())?;
    }
    txn.commit().map_err(|error| error.to_string())
}

fn signature_message(purpose: &str, challenge_id: &str, challenge: &str) -> Vec<u8> {
    format!("LibreFi/customer-auth/v1\n{purpose}\n{challenge_id}\n{challenge}").into_bytes()
}

fn verify_customer_signature(
    public_key: &str,
    signature: &str,
    purpose: &str,
    challenge_id: &str,
    challenge: &str,
) -> Result<bool, String> {
    let public_key_bytes = decode_hex::<32>(public_key)?;
    let signature_bytes = decode_hex::<64>(signature)?;
    let verifying_key = VerifyingKey::from_bytes(&public_key_bytes)
        .map_err(|_| "Invalid customer public key".to_string())?;
    let signature = Signature::from_bytes(&signature_bytes);
    let message = signature_message(purpose, challenge_id, challenge);

    Ok(verifying_key.verify_strict(&message, &signature).is_ok())
}

/// Creates a short-lived challenge. Registration is authorized by the current
/// browser token; authentication is authorized by an already-registered key.
pub fn issue_customer_challenge(
    purpose: &str,
    public_key: &str,
    browser_token: Option<&str>,
    voucher_code: Option<&str>,
    client_ip: Option<&str>,
) -> Result<(String, String, u64), String> {
    if purpose != "register" && purpose != "authenticate" && purpose != "join" {
        return Err("Unsupported customer authentication purpose".to_string());
    }

    if purpose == "join" {
        enforce_join_rate_limit(client_ip)?;
    }

    let public_key_bytes = decode_hex::<32>(public_key)?;
    VerifyingKey::from_bytes(&public_key_bytes)
        .map_err(|_| "Invalid customer public key".to_string())?;
    let canonical_public_key = encode_hex(&public_key_bytes);
    let key_hash = hash_recovery_token(&canonical_public_key);
    let challenge_id = generate_secure_id()?;
    let challenge = generate_secure_id()?;
    let now = current_timestamp();
    let expires_at = now.saturating_add(CHALLENGE_TTL_SECONDS);

    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;

    let mut voucher_code_hash = None;
    let session_id = if purpose == "register" {
        let token = browser_token.ok_or_else(|| "Browser token is required".to_string())?;
        if !valid_browser_token(token) {
            return Err("Invalid browser token".to_string());
        }

        let token_hash = hash_recovery_token(token);
        let tokens = write_txn
            .open_table(BROWSER_TOKENS_TABLE)
            .map_err(|error| error.to_string())?;
        let session_id = tokens
            .get(token_hash.as_str())
            .map_err(|error| error.to_string())?
            .map(|value| value.value().to_string())
            .ok_or_else(|| "Browser token is not recognized".to_string())?;
        drop(tokens);

        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        if sessions
            .get(session_id.as_str())
            .map_err(|error| error.to_string())?
            .is_none()
        {
            return Err("Customer session not found".to_string());
        }
        session_id
    } else if purpose == "authenticate" {
        let keys = write_txn
            .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
            .map_err(|error| error.to_string())?;
        let record_json = keys
            .get(key_hash.as_str())
            .map_err(|error| error.to_string())?
            .map(|value| value.value().to_string())
            .ok_or_else(|| "Customer key is not registered".to_string())?;
        drop(keys);

        let record: CustomerDeviceKey =
            serde_json::from_str(&record_json).map_err(|error| error.to_string())?;
        if record.key_hash != key_hash || record.revoked_at.is_some() {
            return Err("Customer key is not active".to_string());
        }

        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        if sessions
            .get(record.session_id.as_str())
            .map_err(|error| error.to_string())?
            .is_none()
        {
            return Err("Customer session not found".to_string());
        }
        record.session_id
    } else {
        let code = voucher_code
            .ok_or_else(|| "Voucher code is required".to_string())?
            .trim()
            .to_ascii_lowercase();
        if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err("Invalid voucher code".to_string());
        }
        let vouchers = write_txn
            .open_table(VOUCHERS_TABLE)
            .map_err(|e| e.to_string())?;
        let voucher_json = vouchers
            .get(code.as_str())
            .map_err(|e| e.to_string())?
            .map(|v| v.value().to_string())
            .ok_or_else(|| "Voucher not found".to_string())?;
        drop(vouchers);
        let voucher: Voucher = serde_json::from_str(&voucher_json).map_err(|e| e.to_string())?;
        if !voucher.used {
            return Err("Voucher is not available for device recovery".to_string());
        }
        let session_id = voucher
            .session_id
            .ok_or_else(|| "Voucher session not found".to_string())?;

        // A single-device voucher may only be used with the device identity
        // that was registered when its session was first established. It must
        // never enroll a new key through the voucher-join path.
        if voucher.max_devices <= 1 {
            let existing_key_is_valid = {
                let keys = write_txn
                    .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
                    .map_err(|e| e.to_string())?;
                let record_json = keys
                    .get(key_hash.as_str())
                    .map_err(|e| e.to_string())?
                    .map(|value| value.value().to_string());
                match record_json {
                    Some(encoded) => {
                        let record: CustomerDeviceKey =
                            serde_json::from_str(&encoded).map_err(|e| e.to_string())?;
                        record.session_id == session_id && record.revoked_at.is_none()
                    }
                    None => false,
                }
            };
            let matching_mac_is_registered = if let Some(mac) = current_client_mac(client_ip) {
                registered_device_key_for_mac_in_transaction(&write_txn, &session_id, &mac)?
                    .is_some()
            } else {
                false
            };
            if !existing_key_is_valid && !matching_mac_is_registered {
                return Err("Original customer device identity could not be verified".to_string());
            }
        }

        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;
        let session_json = sessions
            .get(session_id.as_str())
            .map_err(|e| e.to_string())?
            .map(|v| v.value().to_string())
            .ok_or_else(|| "Customer session not found".to_string())?;
        drop(sessions);
        let session: crate::utils::db::Session =
            serde_json::from_str(&session_json).map_err(|e| e.to_string())?;
        if session.recovery_voucher_code.as_deref() != Some(code.as_str()) {
            return Err("Voucher is no longer the current session credential".to_string());
        }
        voucher_code_hash = Some(hash_recovery_token(&code));
        session_id
    };

    let record = CustomerAuthChallenge {
        challenge_id: challenge_id.clone(),
        challenge: challenge.clone(),
        purpose: purpose.to_string(),
        session_id,
        key_hash,
        created_at: now,
        expires_at,
        used_at: None,
        voucher_code_hash,
    };
    let record_json = serde_json::to_string(&record).map_err(|error| error.to_string())?;

    let mut challenges = write_txn
        .open_table(CUSTOMER_AUTH_CHALLENGES_TABLE)
        .map_err(|error| error.to_string())?;

    // Keep the persistent challenge table bounded by pruning expired or used entries.
    let expired_ids = challenges
        .iter()
        .map_err(|error| error.to_string())?
        .map(|entry| {
            let (key, value) = entry.map_err(|error| error.to_string())?;
            let record: CustomerAuthChallenge =
                serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
            Ok(if record.expires_at <= now || record.used_at.is_some() {
                Some(key.value().to_string())
            } else {
                None
            })
        })
        .collect::<Result<Vec<_>, String>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    for expired_id in expired_ids {
        challenges
            .remove(expired_id.as_str())
            .map_err(|error| error.to_string())?;
    }

    challenges
        .insert(challenge_id.as_str(), record_json.as_str())
        .map_err(|error| error.to_string())?;
    drop(challenges);

    write_txn.commit().map_err(|error| error.to_string())?;
    Ok((challenge_id, challenge, expires_at))
}

/// Verifies and consumes a challenge. Every valid challenge can be used once.
pub fn complete_customer_challenge(
    purpose: &str,
    challenge_id: &str,
    public_key: &str,
    signature: &str,
    browser_token: Option<&str>,
    voucher_code: Option<&str>,
    client_ip: Option<&str>,
) -> Result<CustomerAuthResult, String> {
    if purpose != "register" && purpose != "authenticate" && purpose != "join" {
        return Err("Unsupported customer authentication purpose".to_string());
    }

    let public_key_bytes = decode_hex::<32>(public_key)?;
    VerifyingKey::from_bytes(&public_key_bytes)
        .map_err(|_| "Invalid customer public key".to_string())?;
    let canonical_public_key = encode_hex(&public_key_bytes);
    let key_hash = hash_recovery_token(&canonical_public_key);
    let now = current_timestamp();

    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;

    let mut challenges = write_txn
        .open_table(CUSTOMER_AUTH_CHALLENGES_TABLE)
        .map_err(|error| error.to_string())?;
    let challenge_json = challenges
        .get(challenge_id)
        .map_err(|error| error.to_string())?
        .map(|value| value.value().to_string())
        .ok_or_else(|| "Customer challenge not found".to_string())?;
    let mut challenge: CustomerAuthChallenge =
        serde_json::from_str(&challenge_json).map_err(|error| error.to_string())?;

    let supplied_voucher_hash =
        voucher_code.map(|code| hash_recovery_token(&code.trim().to_ascii_lowercase()));
    if challenge.challenge_id != challenge_id
        || challenge.purpose != purpose
        || challenge.voucher_code_hash != supplied_voucher_hash
        || challenge.key_hash != key_hash
        || challenge.used_at.is_some()
        || challenge.expires_at <= now
    {
        return Err("Customer challenge is invalid or expired".to_string());
    }

    let signature_valid = verify_customer_signature(
        &canonical_public_key,
        signature,
        purpose,
        challenge_id,
        &challenge.challenge,
    )?;

    // Consume the challenge even when its signature is invalid, preventing
    // repeated guesses against the same challenge.
    challenge.used_at = Some(now);
    let updated_challenge = serde_json::to_string(&challenge).map_err(|error| error.to_string())?;
    challenges
        .insert(challenge_id, updated_challenge.as_str())
        .map_err(|error| error.to_string())?;
    drop(challenges);

    if !signature_valid {
        write_txn.commit().map_err(|error| error.to_string())?;
        return Err("Customer signature is invalid".to_string());
    }

    if purpose == "register" {
        let token = browser_token.ok_or_else(|| "Browser token is required".to_string())?;
        if !valid_browser_token(token) {
            return Err("Invalid browser token".to_string());
        }
        let token_hash = hash_recovery_token(token);
        let tokens = write_txn
            .open_table(BROWSER_TOKENS_TABLE)
            .map_err(|error| error.to_string())?;
        let token_session_id = tokens
            .get(token_hash.as_str())
            .map_err(|error| error.to_string())?
            .map(|value| value.value().to_string());
        drop(tokens);

        if token_session_id.as_deref() != Some(challenge.session_id.as_str()) {
            write_txn.commit().map_err(|error| error.to_string())?;
            return Err("Browser token does not own this session".to_string());
        }

        let max_devices = max_devices_for_session(&write_txn, &challenge.session_id)?;
        let mut keys = write_txn
            .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
            .map_err(|error| error.to_string())?;
        let existing_json = {
            keys.get(key_hash.as_str())
                .map_err(|error| error.to_string())?
                .map(|value| value.value().to_string())
        };

        let matching_logical_device_id = if existing_json.is_none() {
            let mapped_key_hash = {
                let mappings = write_txn
                    .open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
                    .map_err(|error| error.to_string())?;
                mappings
                    .get(token_hash.as_str())
                    .map_err(|error| error.to_string())?
                    .map(|value| value.value().to_string())
            };
            let mapped_record = if let Some(mapped_key_hash) = mapped_key_hash {
                keys.get(mapped_key_hash.as_str())
                    .map_err(|error| error.to_string())?
                    .map(|value| serde_json::from_str::<CustomerDeviceKey>(value.value()))
                    .transpose()
                    .map_err(|error| error.to_string())?
            } else {
                None
            };
            // The browser token is already mapped server-side to this active
            // key, so it remains a valid logical-device link even if the
            // gateway now observes a different randomized MAC address.
            mapped_record.and_then(|record| {
                (record.session_id == challenge.session_id && record.revoked_at.is_none())
                    .then(|| logical_device_identity(&record))
            })
        } else {
            None
        };

        if existing_json.is_none() && matching_logical_device_id.is_none() {
            let registered_ids = keys
                .iter()
                .map_err(|error| error.to_string())?
                .map(|entry| {
                    let (_, value) = entry.map_err(|error| error.to_string())?;
                    let record: CustomerDeviceKey =
                        serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
                    Ok(
                        if record.session_id == challenge.session_id && record.revoked_at.is_none()
                        {
                            Some(logical_device_identity(&record))
                        } else {
                            None
                        },
                    )
                })
                .collect::<Result<Vec<_>, String>>()?
                .into_iter()
                .flatten()
                .collect::<std::collections::HashSet<_>>();
            if registered_ids.len() as u64 >= max_devices {
                drop(keys);
                write_txn.commit().map_err(|error| error.to_string())?;
                return Err("This voucher has reached its device limit".to_string());
            }
        }

        let key_conflict = if let Some(existing_json) = existing_json {
            let mut existing: CustomerDeviceKey =
                serde_json::from_str(&existing_json).map_err(|error| error.to_string())?;
            let conflict =
                existing.session_id != challenge.session_id || existing.revoked_at.is_some();
            if !conflict {
                existing.last_ip = client_ip
                    .and_then(|ip| ip.parse::<std::net::Ipv4Addr>().ok())
                    .map(|ip| ip.to_string())
                    .or(existing.last_ip);
                existing.last_mac = current_client_mac(client_ip).or(existing.last_mac);
                let updated =
                    serde_json::to_string(&existing).map_err(|error| error.to_string())?;
                keys.insert(key_hash.as_str(), updated.as_str())
                    .map_err(|error| error.to_string())?;
            }
            conflict
        } else {
            let record = CustomerDeviceKey {
                key_hash: key_hash.clone(),
                session_id: challenge.session_id.clone(),
                public_key: canonical_public_key,
                created_at: now,
                revoked_at: None,
                last_ip: client_ip
                    .and_then(|ip| ip.parse::<std::net::Ipv4Addr>().ok())
                    .map(|ip| ip.to_string()),
                last_mac: current_client_mac(client_ip),
                logical_device_id: matching_logical_device_id.or(Some(generate_secure_id()?)),
            };
            let record_json = serde_json::to_string(&record).map_err(|error| error.to_string())?;
            keys.insert(key_hash.as_str(), record_json.as_str())
                .map_err(|error| error.to_string())?;
            false
        };
        drop(keys);

        if key_conflict {
            write_txn.commit().map_err(|error| error.to_string())?;
            return Err("Customer key is already assigned or revoked".to_string());
        }
        {
            let mut device_tokens = write_txn
                .open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
                .map_err(|error| error.to_string())?;
            device_tokens
                .insert(token_hash.as_str(), key_hash.as_str())
                .map_err(|error| error.to_string())?;
        }
        write_txn.commit().map_err(|error| error.to_string())?;
        if let Ok(Some(logical_id)) =
            customer_device_key_for_browser_token(&challenge.session_id, token)
        {
            crate::utils::wifi_monitor::record_device_activity(&challenge.session_id, &logical_id);
        }
        if let Err(error) = refresh_customer_session_authorization(&challenge.session_id) {
            crate::debug_eprintln!("Could not authorize registered customer devices: {error}");
        }

        return Ok(CustomerAuthResult {
            session_id: challenge.session_id,
            browser_token: None,
        });
    }

    if purpose == "join" {
        let code = voucher_code
            .ok_or_else(|| "Voucher code is required".to_string())?
            .trim()
            .to_ascii_lowercase();
        let vouchers = write_txn
            .open_table(VOUCHERS_TABLE)
            .map_err(|e| e.to_string())?;
        let voucher_json = vouchers
            .get(code.as_str())
            .map_err(|e| e.to_string())?
            .map(|v| v.value().to_string());
        drop(vouchers);
        let Some(voucher_json) = voucher_json else {
            write_txn.commit().map_err(|e| e.to_string())?;
            return Err("Voucher not found".to_string());
        };
        let voucher: Voucher = serde_json::from_str(&voucher_json).map_err(|e| e.to_string())?;
        if !voucher.used
            || voucher.session_id.as_deref() != Some(challenge.session_id.as_str())
            || challenge.voucher_code_hash.as_deref() != Some(hash_recovery_token(&code).as_str())
        {
            write_txn.commit().map_err(|e| e.to_string())?;
            return Err("Voucher cannot authorize this device".to_string());
        }
        let session_json = {
            let sessions = write_txn
                .open_table(SESSIONS_TABLE)
                .map_err(|e| e.to_string())?;
            sessions
                .get(challenge.session_id.as_str())
                .map_err(|e| e.to_string())?
                .map(|v| v.value().to_string())
        };
        let Some(session_json) = session_json else {
            write_txn.commit().map_err(|e| e.to_string())?;
            return Err("Customer session not found".to_string());
        };
        let session: crate::utils::db::Session =
            serde_json::from_str(&session_json).map_err(|e| e.to_string())?;
        if session.recovery_voucher_code.as_deref() != Some(code.as_str()) {
            write_txn.commit().map_err(|e| e.to_string())?;
            return Err("Voucher is no longer the current session credential".to_string());
        }
        let existing_json = {
            let keys = write_txn
                .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
                .map_err(|e| e.to_string())?;
            keys.get(key_hash.as_str())
                .map_err(|e| e.to_string())?
                .map(|v| v.value().to_string())
        };
        let matching_logical_device_id = if existing_json.is_none() {
            if let Some(mac) = current_client_mac(client_ip) {
                let key_hash = registered_device_key_for_mac_in_transaction(
                    &write_txn,
                    &challenge.session_id,
                    &mac,
                )?;
                if let Some(key_hash) = key_hash {
                    logical_device_identity_for_key_in_transaction(
                        &write_txn,
                        &challenge.session_id,
                        &key_hash,
                    )?
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        if voucher.max_devices <= 1
            && existing_json.is_none()
            && matching_logical_device_id.is_none()
        {
            write_txn.commit().map_err(|e| e.to_string())?;
            return Err("Original customer device identity could not be verified".to_string());
        }
        let mut existing_record = existing_json
            .map(|encoded| serde_json::from_str::<CustomerDeviceKey>(&encoded))
            .transpose()
            .map_err(|e| e.to_string())?;

        if voucher.max_devices <= 1
            && matching_logical_device_id.is_none()
            && existing_record.as_ref().is_none_or(|record| {
                record.session_id != challenge.session_id || record.revoked_at.is_some()
            })
        {
            write_txn.commit().map_err(|e| e.to_string())?;
            return Err("Original customer device identity could not be verified".to_string());
        }

        let can_reauthorize_revoked_key = existing_record
            .as_ref()
            .is_some_and(|record| record.revoked_at.is_some() && voucher.max_devices > 1);
        // A multi-device voucher explicitly permits an already-registered
        // physical device to join this shared session, even when its identity
        // was previously associated with another session. The device limit
        // below is enforced against the destination session before reassignment.
        // Single-device vouchers retain the original-device restriction.
        let can_move_from_previous_session = existing_record.as_ref().is_some_and(|record| {
            record.session_id != challenge.session_id
                && record.revoked_at.is_none()
                && voucher.max_devices > 1
        });
        if existing_record.as_ref().is_some_and(|record| {
            record.session_id != challenge.session_id
                && !can_reauthorize_revoked_key
                && !can_move_from_previous_session
        }) {
            if let Some(record) = existing_record.as_ref() {
                let prior_session_exists = {
                    let sessions = write_txn
                        .open_table(SESSIONS_TABLE)
                        .map_err(|error| error.to_string())?;
                    sessions
                        .get(record.session_id.as_str())
                        .map_err(|error| error.to_string())?
                        .is_some()
                };
                crate::debug_eprintln!(
                    "Customer join key conflict: key_revoked={}, prior_session_exists={}",
                    record.revoked_at.is_some(),
                    prior_session_exists
                );
            }
            write_txn.commit().map_err(|e| e.to_string())?;
            return Err("Customer key is already assigned or revoked".to_string());
        }

        if can_reauthorize_revoked_key
            || can_move_from_previous_session
            || (existing_record.is_none() && matching_logical_device_id.is_none())
        {
            let count = {
                let keys = write_txn
                    .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
                    .map_err(|e| e.to_string())?;
                keys.iter()
                    .map_err(|e| e.to_string())?
                    .map(|entry| {
                        let (_, value) = entry.map_err(|e| e.to_string())?;
                        let record: CustomerDeviceKey =
                            serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
                        Ok(
                            if record.session_id == challenge.session_id
                                && record.revoked_at.is_none()
                            {
                                Some(logical_device_identity(&record))
                            } else {
                                None
                            },
                        )
                    })
                    .collect::<Result<Vec<_>, String>>()?
                    .into_iter()
                    .flatten()
                    .collect::<std::collections::HashSet<_>>()
                    .len()
            };
            if count as u64 >= voucher.max_devices {
                write_txn.commit().map_err(|e| e.to_string())?;
                return Err("This voucher has reached its device limit".to_string());
            }
        }

        let mut record = if let Some(existing) = existing_record.take() {
            existing
        } else {
            CustomerDeviceKey {
                key_hash: key_hash.clone(),
                session_id: challenge.session_id.clone(),
                public_key: canonical_public_key.clone(),
                created_at: now,
                revoked_at: None,
                last_ip: None,
                last_mac: None,
                logical_device_id: matching_logical_device_id
                    .clone()
                    .or(Some(generate_secure_id()?)),
            }
        };
        if can_reauthorize_revoked_key {
            // Re-enroll a device whose previous customer account was deleted.
            record.session_id = challenge.session_id.clone();
            record.public_key = canonical_public_key;
            record.created_at = now;
            record.revoked_at = None;
        } else if can_move_from_previous_session {
            // The key proves possession of this physical device identity.
            // A multi-device voucher permits it to join this shared session.
            record.session_id = challenge.session_id.clone();
        }
        record.last_ip = client_ip
            .and_then(|ip| ip.parse::<std::net::Ipv4Addr>().ok())
            .map(|ip| ip.to_string())
            .or(record.last_ip);
        record.last_mac = current_client_mac(client_ip).or(record.last_mac);
        if record.logical_device_id.is_none() {
            record.logical_device_id = matching_logical_device_id.or(Some(generate_secure_id()?));
        }

        let encoded = serde_json::to_string(&record).map_err(|e| e.to_string())?;
        let mut keys = write_txn
            .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
            .map_err(|e| e.to_string())?;
        keys.insert(key_hash.as_str(), encoded.as_str())
            .map_err(|e| e.to_string())?;
        drop(keys);
        let browser_token = generate_browser_token()?;
        let token_hash = hash_recovery_token(&browser_token);
        let mut tokens = write_txn
            .open_table(BROWSER_TOKENS_TABLE)
            .map_err(|e| e.to_string())?;
        tokens
            .insert(token_hash.as_str(), challenge.session_id.as_str())
            .map_err(|e| e.to_string())?;
        drop(tokens);
        {
            let mut device_tokens = write_txn
                .open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
                .map_err(|e| e.to_string())?;
            device_tokens
                .insert(token_hash.as_str(), key_hash.as_str())
                .map_err(|e| e.to_string())?;
        }
        write_txn.commit().map_err(|e| e.to_string())?;
        if let Ok(Some(logical_id)) =
            customer_device_key_for_browser_token(&challenge.session_id, &browser_token)
        {
            crate::utils::wifi_monitor::record_device_activity(&challenge.session_id, &logical_id);
        }
        if let Err(error) = refresh_customer_session_authorization(&challenge.session_id) {
            crate::debug_eprintln!("Could not authorize joined customer devices: {error}");
        }
        return Ok(CustomerAuthResult {
            session_id: challenge.session_id,
            browser_token: Some(browser_token),
        });
    }

    let keys = write_txn
        .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
        .map_err(|error| error.to_string())?;
    let record_json = keys
        .get(key_hash.as_str())
        .map_err(|error| error.to_string())?
        .map(|value| value.value().to_string())
        .ok_or_else(|| "Customer key is not registered".to_string())?;
    drop(keys);

    let mut record: CustomerDeviceKey =
        serde_json::from_str(&record_json).map_err(|error| error.to_string())?;
    if record.session_id != challenge.session_id || record.revoked_at.is_some() {
        write_txn.commit().map_err(|error| error.to_string())?;
        return Err("Customer key is not active".to_string());
    }

    let session_exists = {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        sessions
            .get(challenge.session_id.as_str())
            .map_err(|error| error.to_string())?
            .is_some()
    };
    if !session_exists {
        write_txn.commit().map_err(|error| error.to_string())?;
        return Err("Customer session not found".to_string());
    }

    record.last_ip = client_ip
        .and_then(|ip| ip.parse::<std::net::Ipv4Addr>().ok())
        .map(|ip| ip.to_string())
        .or(record.last_ip);
    record.last_mac = current_client_mac(client_ip).or(record.last_mac);
    let updated_key = serde_json::to_string(&record).map_err(|e| e.to_string())?;
    {
        let mut keys = write_txn
            .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
            .map_err(|e| e.to_string())?;
        keys.insert(key_hash.as_str(), updated_key.as_str())
            .map_err(|e| e.to_string())?;
    }
    let browser_token = generate_browser_token()?;
    let token_hash = hash_recovery_token(&browser_token);
    let mut tokens = write_txn
        .open_table(BROWSER_TOKENS_TABLE)
        .map_err(|error| error.to_string())?;
    tokens
        .insert(token_hash.as_str(), challenge.session_id.as_str())
        .map_err(|error| error.to_string())?;
    drop(tokens);
    {
        let mut device_tokens = write_txn
            .open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
            .map_err(|error| error.to_string())?;
        device_tokens
            .insert(token_hash.as_str(), key_hash.as_str())
            .map_err(|error| error.to_string())?;
    }

    write_txn.commit().map_err(|error| error.to_string())?;
    if let Ok(Some(logical_id)) =
        customer_device_key_for_browser_token(&challenge.session_id, &browser_token)
    {
        crate::utils::wifi_monitor::record_device_activity(&challenge.session_id, &logical_id);
    }
    if let Err(error) = refresh_customer_session_authorization(&challenge.session_id) {
        crate::debug_eprintln!("Could not authorize authenticated customer devices: {error}");
    }

    Ok(CustomerAuthResult {
        session_id: challenge.session_id,
        browser_token: Some(browser_token),
    })
}

/// Resolve the logical device identity associated with an authenticated browser token.
/// Multiple browser keys mapped to one physical device return the same identity.
/// Legacy tokens without a device mapping return None.
/// Resolve a browser token to an active registered device key while the
/// caller already owns the database write transaction.
pub fn registered_device_key_for_browser_token_in_transaction(
    write_txn: &redb::WriteTransaction,
    session_id: &str,
    token: &str,
) -> Result<Option<String>, String> {
    let token_hash = hash_recovery_token(token);
    let key_hash = {
        let mappings = write_txn
            .open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
            .map_err(|error| error.to_string())?;
        mappings
            .get(token_hash.as_str())
            .map_err(|error| error.to_string())?
            .map(|value| value.value().to_string())
    };
    let Some(key_hash) = key_hash else {
        return Ok(None);
    };
    let record = {
        let keys = write_txn
            .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
            .map_err(|error| error.to_string())?;
        keys.get(key_hash.as_str())
            .map_err(|error| error.to_string())?
            .map(|value| serde_json::from_str::<CustomerDeviceKey>(value.value()))
            .transpose()
            .map_err(|error| error.to_string())?
    };
    Ok(record
        .filter(|record| record.session_id == session_id && record.revoked_at.is_none())
        .map(|record| record.key_hash))
}

/// Find the active registered device key that was last observed with this MAC.
/// The MAC is only a lookup hint; callers must also require the original used
/// voucher before using this result to recover a session.
pub fn logical_device_identity_for_key_in_transaction(
    write_txn: &redb::WriteTransaction,
    session_id: &str,
    key_hash: &str,
) -> Result<Option<String>, String> {
    let keys = write_txn
        .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
        .map_err(|error| error.to_string())?;
    let record = keys
        .get(key_hash)
        .map_err(|error| error.to_string())?
        .map(|value| serde_json::from_str::<CustomerDeviceKey>(value.value()))
        .transpose()
        .map_err(|error| error.to_string())?;
    Ok(record
        .filter(|record| record.session_id == session_id && record.revoked_at.is_none())
        .map(|record| logical_device_identity(&record)))
}

pub fn registered_device_key_for_mac_in_transaction(
    write_txn: &redb::WriteTransaction,
    session_id: &str,
    mac: &str,
) -> Result<Option<String>, String> {
    let normalized_mac = mac.trim().to_ascii_lowercase();
    let keys = write_txn
        .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
        .map_err(|error| error.to_string())?;
    let mut match_for_device: Option<(String, String)> = None;
    for entry in keys.iter().map_err(|error| error.to_string())? {
        let (key, value) = entry.map_err(|error| error.to_string())?;
        let record: CustomerDeviceKey =
            serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
        if record.session_id != session_id
            || record.revoked_at.is_some()
            || record.last_mac.as_deref() != Some(normalized_mac.as_str())
        {
            continue;
        }

        let logical_id = logical_device_identity(&record);
        match match_for_device.as_ref() {
            Some((_, existing_logical_id)) if existing_logical_id != &logical_id => {
                // A MAC shared by multiple logical devices is ambiguous. Never
                // choose whichever database row happens to be iterated first.
                return Ok(None);
            }
            Some(_) => {}
            None => match_for_device = Some((key.value().to_string(), logical_id)),
        }
    }
    Ok(match_for_device.map(|(key_hash, _)| key_hash))
}

/// Resolve a MAC to one unambiguous logical device for a session. MAC remains
/// recognition evidence only; callers must also verify the original used voucher.
pub fn logical_device_identity_for_mac_in_read_transaction(
    read_txn: &redb::ReadTransaction,
    session_id: &str,
    mac: &str,
) -> Result<Option<String>, String> {
    let normalized_mac = mac.trim().to_ascii_lowercase();
    let keys = read_txn
        .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
        .map_err(|error| error.to_string())?;
    let mut match_for_device: Option<String> = None;
    for entry in keys.iter().map_err(|error| error.to_string())? {
        let (_, value) = entry.map_err(|error| error.to_string())?;
        let record: CustomerDeviceKey =
            serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
        if record.session_id != session_id
            || record.revoked_at.is_some()
            || record.last_mac.as_deref() != Some(normalized_mac.as_str())
        {
            continue;
        }

        let logical_id = logical_device_identity(&record);
        match match_for_device.as_ref() {
            Some(existing_logical_id) if existing_logical_id != &logical_id => {
                return Ok(None);
            }
            Some(_) => {}
            None => match_for_device = Some(logical_id),
        }
    }
    Ok(match_for_device)
}

pub fn customer_device_key_for_browser_token(
    session_id: &str,
    token: &str,
) -> Result<Option<String>, String> {
    let token_hash = hash_recovery_token(token);
    let db = get_db();
    let txn = db.begin_read().map_err(|error| error.to_string())?;
    let key_hash = {
        let table = txn
            .open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
            .map_err(|error| error.to_string())?;
        table
            .get(token_hash.as_str())
            .map_err(|error| error.to_string())?
            .map(|value| value.value().to_string())
    };
    let Some(key_hash) = key_hash else {
        return Ok(None);
    };
    let keys = txn
        .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
        .map_err(|error| error.to_string())?;
    let record = keys
        .get(key_hash.as_str())
        .map_err(|error| error.to_string())?
        .map(|value| serde_json::from_str::<CustomerDeviceKey>(value.value()))
        .transpose()
        .map_err(|error| error.to_string())?;
    Ok(record
        .filter(|record| record.session_id == session_id && record.revoked_at.is_none())
        .map(|record| logical_device_identity(&record)))
}

/// Reconcile every registered device for one customer session with the
/// captive-portal allowlist. Device identity is authoritative here; the
/// legacy USERS_TABLE is not populated by the multi-device voucher flow.
static CUSTOMER_AUTHORIZATION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Reapply gateway authorization for every stored customer session after the
/// captive-portal nftables table is rebuilt. The per-session helper preserves
/// MAC addresses shared by other currently authorized sessions.
pub fn refresh_all_customer_session_authorizations() -> Result<(), String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|error| error.to_string())?;
    let session_ids = {
        let sessions = read_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        sessions
            .iter()
            .map_err(|error| error.to_string())?
            .map(|entry| {
                let (key, _) = entry.map_err(|error| error.to_string())?;
                Ok(key.value().to_string())
            })
            .collect::<Result<Vec<_>, String>>()?
    };
    drop(read_txn);

    for session_id in session_ids {
        refresh_customer_session_authorization(&session_id)?;
    }
    Ok(())
}

pub fn refresh_customer_session_authorization(session_id: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let _ = session_id;
        return Ok(());
    }

    #[cfg(not(windows))]
    {
        let _authorization_guard = CUSTOMER_AUTHORIZATION_LOCK
            .lock()
            .map_err(|_| "Customer authorization lock is poisoned".to_string())?;

        let db = get_db();
        let read_txn = db.begin_read().map_err(|error| error.to_string())?;
        let now = current_timestamp();

        let active_timeouts = {
            let sessions = read_txn
                .open_table(SESSIONS_TABLE)
                .map_err(|error| error.to_string())?;
            sessions
                .iter()
                .map_err(|error| error.to_string())?
                .map(|entry| {
                    let (key, value) = entry.map_err(|error| error.to_string())?;
                    let mut session: crate::utils::db::Session =
                        serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
                    session.settle(now);
                    let timeout = if !session.paused
                        && session.remaining_seconds > 0
                        && session.expired_at.is_none()
                    {
                        Some(session.remaining_seconds)
                    } else {
                        None
                    };
                    Ok((key.value().to_string(), timeout))
                })
                .collect::<Result<std::collections::HashMap<_, _>, String>>()?
        };

        let (target_macs, authorized_macs) = {
            let keys = read_txn
                .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
                .map_err(|error| error.to_string())?;
            let mut target_macs = std::collections::BTreeSet::new();
            let mut authorized_macs = std::collections::HashMap::<String, u64>::new();

            for entry in keys.iter().map_err(|error| error.to_string())? {
                let (_, value) = entry.map_err(|error| error.to_string())?;
                let record: CustomerDeviceKey =
                    serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
                if record.revoked_at.is_some() {
                    continue;
                }

                let Some(mac) = record.last_mac.as_deref() else {
                    continue;
                };
                let normalized = mac.trim().replace('-', ":").to_ascii_lowercase();
                let parts: Vec<&str> = normalized.split(':').collect();
                if parts.len() != 6
                    || !parts.iter().all(|part| {
                        part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
                {
                    continue;
                }

                if record.session_id == session_id {
                    target_macs.insert(normalized.clone());
                }

                let logical_device_id = logical_device_identity(&record);
                let device_is_active = crate::utils::wifi_monitor::is_device_active(
                    &record.session_id,
                    &logical_device_id,
                );
                if device_is_active {
                    if let Some(Some(timeout)) = active_timeouts.get(&record.session_id) {
                        authorized_macs
                            .entry(normalized)
                            .and_modify(|existing| *existing = (*existing).max(*timeout))
                            .or_insert(*timeout);
                    }
                }
            }

            (target_macs, authorized_macs)
        };
        drop(read_txn);

        let mut commands = Vec::with_capacity(target_macs.len() * 2);
        for mac in target_macs {
            commands.push(format!(
                "destroy element inet librefi allowed_macs {{ {mac} }}"
            ));
            if let Some(timeout) = authorized_macs.get(&mac) {
                commands.push(format!(
                    "add element inet librefi allowed_macs {{ {mac} timeout {timeout}s }}"
                ));
            }
        }

        crate::utils::setup_captive_portal::run_nft_batch(&commands)
    }
}

/// Returns active device addresses for gateway-side traffic monitoring.
pub fn list_customer_device_clients()
-> Result<Vec<(String, String, String, String, Option<String>)>, String> {
    let db = get_db();
    let txn = db.begin_read().map_err(|error| error.to_string())?;
    let keys = txn
        .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
        .map_err(|error| error.to_string())?;

    keys.iter()
        .map_err(|error| error.to_string())?
        .map(|entry| {
            let (_, value) = entry.map_err(|error| error.to_string())?;
            let record: CustomerDeviceKey =
                serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
            let logical_device_id = logical_device_identity(&record);
            Ok(match (record.revoked_at, record.last_ip) {
                (None, Some(ip)) => Some((
                    record.key_hash.clone(),
                    logical_device_id,
                    record.session_id,
                    ip,
                    record.last_mac,
                )),
                _ => None,
            })
        })
        .collect::<Result<Vec<_>, String>>()
        .map(|records| records.into_iter().flatten().collect())
}

/// Revokes every browser token and registered device key for a customer
/// inside the caller's redb write transaction.
pub fn revoke_customer_credentials_in_transaction(
    write_txn: &redb::WriteTransaction,
    session_id: &str,
) -> Result<(), String> {
    let token_hashes = {
        let tokens = write_txn
            .open_table(BROWSER_TOKENS_TABLE)
            .map_err(|error| error.to_string())?;
        tokens
            .iter()
            .map_err(|error| error.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|error| error.to_string())?;
                Ok(if value.value() == session_id {
                    Some(key.value().to_string())
                } else {
                    None
                })
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    };

    {
        let mut tokens = write_txn
            .open_table(BROWSER_TOKENS_TABLE)
            .map_err(|error| error.to_string())?;
        for token_hash in &token_hashes {
            tokens
                .remove(token_hash.as_str())
                .map_err(|error| error.to_string())?;
        }
    }

    // Remove the companion browser-token -> device-key entries at the same
    // time as the browser tokens. This prevents stale identity mappings from
    // accumulating after a session's credentials are revoked.
    {
        let mut mappings = write_txn
            .open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
            .map_err(|error| error.to_string())?;
        for token_hash in &token_hashes {
            mappings
                .remove(token_hash.as_str())
                .map_err(|error| error.to_string())?;
        }
    }

    let matching_keys = {
        let keys = write_txn
            .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
            .map_err(|error| error.to_string())?;
        keys.iter()
            .map_err(|error| error.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|error| error.to_string())?;
                let record: CustomerDeviceKey =
                    serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
                Ok(
                    if record.session_id == session_id && record.revoked_at.is_none() {
                        Some((key.value().to_string(), record))
                    } else {
                        None
                    },
                )
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    };

    {
        let mut keys = write_txn
            .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
            .map_err(|error| error.to_string())?;
        for (key_hash, mut record) in matching_keys {
            record.revoked_at = Some(crate::utils::db::current_timestamp());
            let record_json = serde_json::to_string(&record).map_err(|error| error.to_string())?;
            keys.insert(key_hash.as_str(), record_json.as_str())
                .map_err(|error| error.to_string())?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_keys_for_one_logical_device_share_one_identity() {
        let first = CustomerDeviceKey {
            key_hash: "browser-key-one".to_string(),
            session_id: "session".to_string(),
            public_key: "public-one".to_string(),
            created_at: 1,
            revoked_at: None,
            last_ip: None,
            last_mac: None,
            logical_device_id: Some("physical-device-one".to_string()),
        };
        let second = CustomerDeviceKey {
            key_hash: "browser-key-two".to_string(),
            session_id: "session".to_string(),
            public_key: "public-two".to_string(),
            created_at: 2,
            revoked_at: None,
            last_ip: None,
            last_mac: None,
            logical_device_id: Some("physical-device-one".to_string()),
        };
        assert_eq!(
            logical_device_identity(&first),
            logical_device_identity(&second)
        );
    }

    #[test]
    fn mac_lookup_rejects_ambiguous_logical_devices() {
        use crate::utils::db::init_test_db_once;

        init_test_db_once();
        let session_id = generate_secure_id().unwrap();
        let mac = "02:00:00:00:ab:cd";
        let first = CustomerDeviceKey {
            key_hash: generate_secure_id().unwrap(),
            session_id: session_id.clone(),
            public_key: "public-one".to_string(),
            created_at: 1,
            revoked_at: None,
            last_ip: None,
            last_mac: Some(mac.to_string()),
            logical_device_id: Some("logical-one".to_string()),
        };
        let second = CustomerDeviceKey {
            key_hash: generate_secure_id().unwrap(),
            session_id: session_id.clone(),
            public_key: "public-two".to_string(),
            created_at: 2,
            revoked_at: None,
            last_ip: None,
            last_mac: Some(mac.to_string()),
            logical_device_id: Some("logical-one".to_string()),
        };
        {
            let txn = get_db().begin_write().unwrap();
            let mut keys = txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE).unwrap();
            keys.insert(
                first.key_hash.as_str(),
                serde_json::to_string(&first).unwrap().as_str(),
            )
            .unwrap();
            keys.insert(
                second.key_hash.as_str(),
                serde_json::to_string(&second).unwrap().as_str(),
            )
            .unwrap();
            drop(keys);
            txn.commit().unwrap();
        }
        {
            let txn = get_db().begin_write().unwrap();
            let resolved =
                registered_device_key_for_mac_in_transaction(&txn, &session_id, mac).unwrap();
            assert!(resolved.is_some());
            txn.commit().unwrap();
        }
        {
            let txn = get_db().begin_write().unwrap();
            let third = CustomerDeviceKey {
                key_hash: generate_secure_id().unwrap(),
                session_id: session_id.clone(),
                public_key: "public-three".to_string(),
                created_at: 3,
                revoked_at: None,
                last_ip: None,
                last_mac: Some(mac.to_string()),
                logical_device_id: Some("logical-two".to_string()),
            };
            let mut keys = txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE).unwrap();
            keys.insert(
                third.key_hash.as_str(),
                serde_json::to_string(&third).unwrap().as_str(),
            )
            .unwrap();
            drop(keys);
            txn.commit().unwrap();
        }
        {
            let txn = get_db().begin_write().unwrap();
            assert!(
                registered_device_key_for_mac_in_transaction(&txn, &session_id, mac)
                    .unwrap()
                    .is_none()
            );
            txn.commit().unwrap();
        }
        {
            let txn = get_db().begin_read().unwrap();
            assert!(
                logical_device_identity_for_mac_in_read_transaction(&txn, &session_id, mac)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn legacy_key_records_without_logical_ids_remain_readable() {
        let encoded = r#"{
            "key_hash":"legacy-browser-key",
            "session_id":"legacy-session",
            "public_key":"legacy-public-key",
            "created_at":1,
            "revoked_at":null,
            "last_ip":null,
            "last_mac":null
        }"#;
        let record: CustomerDeviceKey = serde_json::from_str(encoded).unwrap();
        assert_eq!(logical_device_identity(&record), "legacy-browser-key");
    }

    #[test]
    fn legacy_browser_keys_remain_separate_logical_devices() {
        let first = CustomerDeviceKey {
            key_hash: "legacy-key-one".to_string(),
            session_id: "session".to_string(),
            public_key: "public-one".to_string(),
            created_at: 1,
            revoked_at: None,
            last_ip: None,
            last_mac: None,
            logical_device_id: None,
        };
        let second = CustomerDeviceKey {
            key_hash: "legacy-key-two".to_string(),
            session_id: "session".to_string(),
            public_key: "public-two".to_string(),
            created_at: 2,
            revoked_at: None,
            last_ip: None,
            last_mac: None,
            logical_device_id: None,
        };
        assert_ne!(
            logical_device_identity(&first),
            logical_device_identity(&second)
        );
    }
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn customer_signature_is_bound_to_purpose_and_challenge_id() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let public_key = encode_hex(signing_key.verifying_key().as_bytes());
        let message = signature_message("authenticate", "challenge-1", "aabb");
        let signature = signing_key.sign(&message);
        let signature_hex = encode_hex(&signature.to_bytes());

        assert!(
            verify_customer_signature(
                &public_key,
                &signature_hex,
                "authenticate",
                "challenge-1",
                "aabb"
            )
            .unwrap()
        );

        assert!(
            !verify_customer_signature(
                &public_key,
                &signature_hex,
                "register",
                "challenge-1",
                "aabb"
            )
            .unwrap()
        );

        assert!(
            !verify_customer_signature(
                &public_key,
                &signature_hex,
                "authenticate",
                "challenge-2",
                "aabb"
            )
            .unwrap()
        );
    }

    #[test]
    fn registration_and_authentication_challenges_are_one_time() {
        use crate::utils::db::{
            Session, create_session_without_device, find_session_by_browser_token,
            generate_browser_token, generate_secure_id, init_test_db_once,
        };

        init_test_db_once();
        let session_id = generate_secure_id().unwrap();
        let browser_token = generate_browser_token().unwrap();
        let session = Session::new(
            "Identity Test".to_string(),
            "127.0.0.1".to_string(),
            current_timestamp(),
        );
        create_session_without_device(&session_id, &session, &browser_token).unwrap();

        // Use a fresh key so this shared test database cannot collide with
        // another identity test that registers a deterministic public key.
        let signing_key_bytes = decode_hex::<32>(&generate_secure_id().unwrap()).unwrap();
        let signing_key = SigningKey::from_bytes(&signing_key_bytes);
        let public_key = encode_hex(signing_key.verifying_key().as_bytes());

        let (register_id, register_challenge, _) =
            issue_customer_challenge("register", &public_key, Some(&browser_token), None, None)
                .unwrap();
        let register_message = signature_message("register", &register_id, &register_challenge);
        let register_signature = encode_hex(&signing_key.sign(&register_message).to_bytes());

        let registered = complete_customer_challenge(
            "register",
            &register_id,
            &public_key,
            &register_signature,
            Some(&browser_token),
            None,
            Some("127.0.0.1"),
        )
        .unwrap();
        assert_eq!(registered.session_id, session_id);
        let registered_device_id =
            customer_device_key_for_browser_token(&session_id, &browser_token)
                .unwrap()
                .expect("registered browser token should map to its logical device");
        assert!(
            complete_customer_challenge(
                "register",
                &register_id,
                &public_key,
                &register_signature,
                Some(&browser_token),
                None,
                Some("127.0.0.1"),
            )
            .is_err()
        );

        let (auth_id, auth_challenge, _) =
            issue_customer_challenge("authenticate", &public_key, None, None, None).unwrap();
        let auth_message = signature_message("authenticate", &auth_id, &auth_challenge);
        let auth_signature = encode_hex(&signing_key.sign(&auth_message).to_bytes());

        let authenticated = complete_customer_challenge(
            "authenticate",
            &auth_id,
            &public_key,
            &auth_signature,
            None,
            None,
            Some("127.0.0.1"),
        )
        .unwrap();
        assert_eq!(authenticated.session_id, session_id);
        let recovered_token = authenticated.browser_token.unwrap();
        assert_eq!(
            customer_device_key_for_browser_token(&session_id, &recovered_token)
                .unwrap()
                .as_deref(),
            Some(registered_device_id.as_str())
        );
        assert_eq!(
            find_session_by_browser_token(&recovered_token)
                .unwrap()
                .as_deref(),
            Some(session_id.as_str())
        );
    }

    #[test]
    fn voucher_join_enforces_unique_device_limit_and_preserves_registered_slots() {
        use crate::utils::db::{
            Session, VOUCHERS_TABLE, Voucher, create_session_without_device,
            generate_browser_token, generate_secure_id, init_test_db_once,
        };

        init_test_db_once();
        let session_id = generate_secure_id().unwrap();
        let browser_token = generate_browser_token().unwrap();
        let voucher_code = generate_secure_id().unwrap()[..6].to_ascii_lowercase();
        let mut session = Session::new(
            "Multi-device test".to_string(),
            "192.168.1.20".to_string(),
            current_timestamp(),
        );
        session.remaining_seconds = 900;
        session.recovery_voucher_code = Some(voucher_code.clone());
        create_session_without_device(&session_id, &session, &browser_token).unwrap();

        let voucher = Voucher {
            code: voucher_code.clone(),
            price: 20.0,
            time: 900,
            used: true,
            max_devices: 3,
            customer_id: None,
            pdf_download_count: 0,
            created_at: Some(current_timestamp()),
            session_id: Some(session_id.clone()),
            redeemed_at: Some(current_timestamp()),
            voucher_reference: None,
        };
        let encoded = serde_json::to_string(&voucher).unwrap();
        {
            let txn = get_db().begin_write().unwrap();
            {
                let mut table = txn.open_table(VOUCHERS_TABLE).unwrap();
                table
                    .insert(voucher_code.as_str(), encoded.as_str())
                    .unwrap();
            }
            txn.commit().unwrap();
        }

        let register = |seed: u8, ip: &str, mac: &str| {
            set_test_client_mac(ip, Some(mac));
            let signing_key = SigningKey::from_bytes(&[seed; 32]);
            let public_key = encode_hex(signing_key.verifying_key().as_bytes());
            let (challenge_id, challenge, _) = issue_customer_challenge(
                "join",
                &public_key,
                None,
                Some(&voucher_code),
                Some("127.0.0.1"),
            )
            .unwrap();
            let signature = encode_hex(
                &signing_key
                    .sign(&signature_message("join", &challenge_id, &challenge))
                    .to_bytes(),
            );
            let result = complete_customer_challenge(
                "join",
                &challenge_id,
                &public_key,
                &signature,
                None,
                Some(&voucher_code),
                Some(ip),
            );
            (public_key, result)
        };

        let first_mac = "02:00:00:00:01:01";
        let second_device_mac = "02:00:00:00:01:02";
        let (first_key, first) = register(31, "192.168.1.21", first_mac);
        assert!(first.unwrap().browser_token.is_some());

        // A second browser with the same observed MAC joins the existing
        // logical device instead of consuming another max_devices slot.
        let (_, second_browser) = register(32, "192.168.1.22", first_mac);
        assert!(second_browser.unwrap().browser_token.is_some());

        // A different MAC is a distinct logical device and consumes slot two.
        let (_, second_device) = register(33, "192.168.1.23", second_device_mac);
        assert!(second_device.unwrap().browser_token.is_some());

        // Rejoining with the first key does not consume another device slot.
        // Keep its original MAC in the test neighbor table so it does not
        // accidentally make the two logical devices share an address.
        set_test_client_mac("192.168.1.23", Some(first_mac));
        let signing_key = SigningKey::from_bytes(&[31u8; 32]);
        let (challenge_id, challenge, _) = issue_customer_challenge(
            "join",
            &first_key,
            None,
            Some(&voucher_code),
            Some("127.0.0.1"),
        )
        .unwrap();
        let signature = encode_hex(
            &signing_key
                .sign(&signature_message("join", &challenge_id, &challenge))
                .to_bytes(),
        );
        assert!(
            complete_customer_challenge(
                "join",
                &challenge_id,
                &first_key,
                &signature,
                None,
                Some(&voucher_code),
                Some("192.168.1.23")
            )
            .unwrap()
            .browser_token
            .is_some()
        );

        // A third distinct device must be rejected once both slots are used.
        let (_, third_device) = register(34, "192.168.1.24", "02:00:00:00:01:03");
        assert!(third_device.is_err());
        set_test_client_mac("192.168.1.24", None);
        let registered_devices_for_session = list_customer_device_clients()
            .unwrap()
            .into_iter()
            .filter_map(|(_, logical_device_id, registered_session, _, _)| {
                (registered_session == session_id).then_some(logical_device_id)
            })
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(registered_devices_for_session.len(), 2);
    }

    #[test]
    fn second_browser_linked_to_registered_device_does_not_consume_another_slot() {
        use crate::utils::db::{
            Session, VOUCHERS_TABLE, Voucher, create_session_without_device,
            generate_browser_token, generate_secure_id, init_test_db_once,
        };

        init_test_db_once();
        let now = current_timestamp();
        let session_id = generate_secure_id().unwrap();
        let first_token = generate_browser_token().unwrap();
        let voucher_code = generate_secure_id().unwrap()[..6].to_ascii_lowercase();
        let mut session = Session::new(
            "Same physical device test".to_string(),
            "192.0.2.70".to_string(),
            now,
        );
        session.remaining_seconds = 900;
        session.recovery_voucher_code = Some(voucher_code.clone());
        create_session_without_device(&session_id, &session, &first_token).unwrap();

        let voucher = Voucher {
            code: voucher_code.clone(),
            price: 20.0,
            time: 900,
            used: true,
            max_devices: 1,
            customer_id: None,
            pdf_download_count: 0,
            created_at: Some(now),
            session_id: Some(session_id.clone()),
            redeemed_at: Some(now),
            voucher_reference: None,
        };
        let encoded = serde_json::to_string(&voucher).unwrap();
        {
            let txn = get_db().begin_write().unwrap();
            txn.open_table(VOUCHERS_TABLE)
                .unwrap()
                .insert(voucher_code.as_str(), encoded.as_str())
                .unwrap();
            txn.commit().unwrap();
        }

        let first_signing_key = SigningKey::from_bytes(&[71u8; 32]);
        let first_public_key = encode_hex(first_signing_key.verifying_key().as_bytes());
        let (register_id, register_challenge, _) = issue_customer_challenge(
            "register",
            &first_public_key,
            Some(&first_token),
            None,
            Some("192.0.2.71"),
        )
        .unwrap();
        let register_signature = encode_hex(
            &first_signing_key
                .sign(&signature_message(
                    "register",
                    &register_id,
                    &register_challenge,
                ))
                .to_bytes(),
        );
        complete_customer_challenge(
            "register",
            &register_id,
            &first_public_key,
            &register_signature,
            Some(&first_token),
            None,
            Some("192.0.2.71"),
        )
        .unwrap();

        // The gateway's MAC+voucher recovery path creates a fresh browser
        // token and maps it to the already-registered logical device key.
        let second_token = generate_browser_token().unwrap();
        let second_token_hash = hash_recovery_token(&second_token);
        let first_key_hash = hash_recovery_token(&first_public_key);
        {
            let txn = get_db().begin_write().unwrap();
            txn.open_table(BROWSER_TOKENS_TABLE)
                .unwrap()
                .insert(second_token_hash.as_str(), session_id.as_str())
                .unwrap();
            txn.open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
                .unwrap()
                .insert(second_token_hash.as_str(), first_key_hash.as_str())
                .unwrap();
            txn.commit().unwrap();
        }

        // A new browser key presented with the recovered browser token is
        // attached to the same logical device and does not consume a slot.
        let second_signing_key = SigningKey::from_bytes(&[72u8; 32]);
        let second_public_key = encode_hex(second_signing_key.verifying_key().as_bytes());
        let (second_id, second_challenge, _) = issue_customer_challenge(
            "register",
            &second_public_key,
            Some(&second_token),
            None,
            Some("192.0.2.72"),
        )
        .unwrap();
        let second_signature = encode_hex(
            &second_signing_key
                .sign(&signature_message(
                    "register",
                    &second_id,
                    &second_challenge,
                ))
                .to_bytes(),
        );
        complete_customer_challenge(
            "register",
            &second_id,
            &second_public_key,
            &second_signature,
            Some(&second_token),
            None,
            Some("192.0.2.72"),
        )
        .unwrap();

        let first_record = {
            let txn = get_db().begin_read().unwrap();
            let keys = txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE).unwrap();
            let encoded = keys.get(first_key_hash.as_str()).unwrap().unwrap();
            serde_json::from_str::<CustomerDeviceKey>(encoded.value()).unwrap()
        };
        let second_key_hash = hash_recovery_token(&second_public_key);
        let second_record = {
            let txn = get_db().begin_read().unwrap();
            let keys = txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE).unwrap();
            let encoded = keys.get(second_key_hash.as_str()).unwrap().unwrap();
            serde_json::from_str::<CustomerDeviceKey>(encoded.value()).unwrap()
        };
        assert_eq!(
            logical_device_identity(&first_record),
            logical_device_identity(&second_record)
        );

        // A separate browser/device cannot exceed the single-device limit.
        let third_signing_key = SigningKey::from_bytes(&[73u8; 32]);
        let third_public_key = encode_hex(third_signing_key.verifying_key().as_bytes());
        let third_token = generate_browser_token().unwrap();
        {
            let txn = get_db().begin_write().unwrap();
            txn.open_table(BROWSER_TOKENS_TABLE)
                .unwrap()
                .insert(
                    hash_recovery_token(&third_token).as_str(),
                    session_id.as_str(),
                )
                .unwrap();
            txn.commit().unwrap();
        }
        let (third_id, third_challenge, _) = issue_customer_challenge(
            "register",
            &third_public_key,
            Some(&third_token),
            None,
            Some("192.0.2.73"),
        )
        .unwrap();
        let third_signature = encode_hex(
            &third_signing_key
                .sign(&signature_message("register", &third_id, &third_challenge))
                .to_bytes(),
        );
        assert!(
            complete_customer_challenge(
                "register",
                &third_id,
                &third_public_key,
                &third_signature,
                Some(&third_token),
                None,
                Some("192.0.2.73"),
            )
            .is_err()
        );
    }

    #[test]
    fn multi_device_join_moves_key_from_prior_session_and_enforces_limit() {
        use crate::utils::db::{
            Session, VOUCHERS_TABLE, Voucher, create_session_without_device,
            generate_browser_token, generate_secure_id, init_test_db_once,
        };

        init_test_db_once();
        let now = current_timestamp();
        let target_session_id = generate_secure_id().unwrap();
        let target_browser_token = generate_browser_token().unwrap();
        let voucher_code = generate_secure_id().unwrap()[..6].to_ascii_lowercase();
        let mut target_session = Session::new(
            "Shared voucher session".to_string(),
            "192.0.2.10".to_string(),
            now,
        );
        target_session.remaining_seconds = 900;
        target_session.recovery_voucher_code = Some(voucher_code.clone());
        create_session_without_device(&target_session_id, &target_session, &target_browser_token)
            .unwrap();

        let voucher = Voucher {
            code: voucher_code.clone(),
            price: 100.0,
            time: 900,
            used: true,
            max_devices: 2,
            customer_id: None,
            pdf_download_count: 0,
            created_at: Some(now),
            session_id: Some(target_session_id.clone()),
            redeemed_at: Some(now),
            voucher_reference: None,
        };
        let encoded_voucher = serde_json::to_string(&voucher).unwrap();
        {
            let txn = get_db().begin_write().unwrap();
            txn.open_table(VOUCHERS_TABLE)
                .unwrap()
                .insert(voucher_code.as_str(), encoded_voucher.as_str())
                .unwrap();
            txn.commit().unwrap();
        }

        let join = |seed: u8, ip: &str| {
            let signing_key = SigningKey::from_bytes(&[seed; 32]);
            let public_key = encode_hex(signing_key.verifying_key().as_bytes());
            let (challenge_id, challenge, _) =
                issue_customer_challenge("join", &public_key, None, Some(&voucher_code), Some(ip))
                    .unwrap();
            let signature = encode_hex(
                &signing_key
                    .sign(&signature_message("join", &challenge_id, &challenge))
                    .to_bytes(),
            );
            let result = complete_customer_challenge(
                "join",
                &challenge_id,
                &public_key,
                &signature,
                None,
                Some(&voucher_code),
                Some(ip),
            );
            (public_key, result)
        };

        // First device occupies one of the three allowed slots.
        assert!(join(61, "192.0.2.61").1.unwrap().browser_token.is_some());

        // A fresh browser gets an empty /api/init session and registers its
        // key there before the customer enters the shared voucher.
        let provisional_session_id = generate_secure_id().unwrap();
        let provisional_token = generate_browser_token().unwrap();
        let provisional_session = Session::new(String::new(), "192.0.2.62".to_string(), now);
        create_session_without_device(
            &provisional_session_id,
            &provisional_session,
            &provisional_token,
        )
        .unwrap();
        let provisional_signing_key = SigningKey::from_bytes(&[62u8; 32]);
        let provisional_public_key = encode_hex(provisional_signing_key.verifying_key().as_bytes());
        let provisional_key_hash = hash_recovery_token(&provisional_public_key);
        {
            let txn = get_db().begin_write().unwrap();
            let record = CustomerDeviceKey {
                key_hash: provisional_key_hash.clone(),
                session_id: provisional_session_id.clone(),
                public_key: provisional_public_key.clone(),
                created_at: now,
                revoked_at: None,
                last_ip: Some("192.0.2.62".to_string()),
                last_mac: None,
                logical_device_id: None,
            };
            let encoded = serde_json::to_string(&record).unwrap();
            txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE)
                .unwrap()
                .insert(provisional_key_hash.as_str(), encoded.as_str())
                .unwrap();
            txn.commit().unwrap();
        }

        let (join_id, join_challenge, _) = issue_customer_challenge(
            "join",
            &provisional_public_key,
            None,
            Some(&voucher_code),
            Some("192.0.2.62"),
        )
        .unwrap();
        let join_signature = encode_hex(
            &provisional_signing_key
                .sign(&signature_message("join", &join_id, &join_challenge))
                .to_bytes(),
        );
        let joined = complete_customer_challenge(
            "join",
            &join_id,
            &provisional_public_key,
            &join_signature,
            None,
            Some(&voucher_code),
            Some("192.0.2.62"),
        )
        .unwrap();

        assert_eq!(joined.session_id, target_session_id);
        let joined_token = joined.browser_token.unwrap();
        assert_eq!(
            crate::utils::db::find_session_by_browser_token(&joined_token)
                .unwrap()
                .as_deref(),
            Some(target_session_id.as_str())
        );
        assert_eq!(
            crate::utils::db::find_session_by_browser_token(&target_browser_token)
                .unwrap()
                .as_deref(),
            Some(target_session_id.as_str()),
            "The first device must remain linked to the same shared session"
        );
        let shared_session = crate::utils::db::get_session(&target_session_id)
            .unwrap()
            .expect("the shared session must remain available after the join");
        assert_eq!(
            shared_session.remaining_seconds, 900,
            "joining a second device must not add or split session time"
        );
        let moved_record = {
            let txn = get_db().begin_read().unwrap();
            let keys = txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE).unwrap();
            let encoded = keys.get(provisional_key_hash.as_str()).unwrap().unwrap();
            serde_json::from_str::<CustomerDeviceKey>(encoded.value()).unwrap()
        };
        assert_eq!(moved_record.session_id, target_session_id);
        assert!(moved_record.revoked_at.is_none());

        // A device with an existing credited session may join a multi-device voucher.
        let protected_session_id = generate_secure_id().unwrap();
        let protected_token = generate_browser_token().unwrap();
        let protected_code = generate_secure_id().unwrap()[..6].to_ascii_lowercase();
        let mut protected_session = Session::new(
            "Another active customer".to_string(),
            "192.0.2.63".to_string(),
            now,
        );
        protected_session.remaining_seconds = 600;
        protected_session.recovery_voucher_code = Some(protected_code);
        create_session_without_device(&protected_session_id, &protected_session, &protected_token)
            .unwrap();
        let protected_signing_key = SigningKey::from_bytes(&[63u8; 32]);
        let protected_public_key = encode_hex(protected_signing_key.verifying_key().as_bytes());
        let protected_key_hash = hash_recovery_token(&protected_public_key);
        {
            let txn = get_db().begin_write().unwrap();
            let record = CustomerDeviceKey {
                key_hash: protected_key_hash.clone(),
                session_id: protected_session_id.clone(),
                public_key: protected_public_key.clone(),
                created_at: now,
                revoked_at: None,
                last_ip: Some("192.0.2.63".to_string()),
                last_mac: None,
                logical_device_id: None,
            };
            let encoded = serde_json::to_string(&record).unwrap();
            txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE)
                .unwrap()
                .insert(protected_key_hash.as_str(), encoded.as_str())
                .unwrap();
            txn.commit().unwrap();
        }
        let (protected_join_id, protected_challenge, _) = issue_customer_challenge(
            "join",
            &protected_public_key,
            None,
            Some(&voucher_code),
            Some("192.0.2.64"),
        )
        .unwrap();
        let protected_signature = encode_hex(
            &protected_signing_key
                .sign(&signature_message(
                    "join",
                    &protected_join_id,
                    &protected_challenge,
                ))
                .to_bytes(),
        );
        let protected_joined = complete_customer_challenge(
            "join",
            &protected_join_id,
            &protected_public_key,
            &protected_signature,
            None,
            Some(&voucher_code),
            Some("192.0.2.64"),
        )
        .expect("a previously used device must join a multi-device voucher");
        assert_eq!(protected_joined.session_id, target_session_id);
        let protected_record = {
            let txn = get_db().begin_read().unwrap();
            let keys = txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE).unwrap();
            let encoded = keys.get(protected_key_hash.as_str()).unwrap().unwrap();
            serde_json::from_str::<CustomerDeviceKey>(encoded.value()).unwrap()
        };
        assert_eq!(protected_record.session_id, target_session_id);

        // The three-device limit still rejects a fourth device, even if its
        // existing key belongs only to an empty provisional session.
        let third_session_id = generate_secure_id().unwrap();
        let third_token = generate_browser_token().unwrap();
        let third_session = Session::new(String::new(), "192.0.2.65".to_string(), now);
        create_session_without_device(&third_session_id, &third_session, &third_token).unwrap();
        let third_signing_key = SigningKey::from_bytes(&[65u8; 32]);
        let third_public_key = encode_hex(third_signing_key.verifying_key().as_bytes());
        let third_key_hash = hash_recovery_token(&third_public_key);
        {
            let txn = get_db().begin_write().unwrap();
            let record = CustomerDeviceKey {
                key_hash: third_key_hash.clone(),
                session_id: third_session_id.clone(),
                public_key: third_public_key.clone(),
                created_at: now,
                revoked_at: None,
                last_ip: Some("192.0.2.65".to_string()),
                last_mac: None,
                logical_device_id: None,
            };
            let encoded = serde_json::to_string(&record).unwrap();
            txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE)
                .unwrap()
                .insert(third_key_hash.as_str(), encoded.as_str())
                .unwrap();
            txn.commit().unwrap();
        }
        let (third_join_id, third_challenge, _) = issue_customer_challenge(
            "join",
            &third_public_key,
            None,
            Some(&voucher_code),
            Some("192.0.2.66"),
        )
        .unwrap();
        let third_signature = encode_hex(
            &third_signing_key
                .sign(&signature_message("join", &third_join_id, &third_challenge))
                .to_bytes(),
        );
        assert!(
            complete_customer_challenge(
                "join",
                &third_join_id,
                &third_public_key,
                &third_signature,
                None,
                Some(&voucher_code),
                Some("192.0.2.66"),
            )
            .is_err()
        );
    }

    #[test]
    fn deleted_customer_device_can_rejoin_with_a_new_multi_device_voucher() {
        use crate::utils::db::{
            Session, VOUCHERS_TABLE, Voucher, create_session_without_device,
            generate_browser_token, generate_secure_id, init_test_db_once,
        };

        init_test_db_once();
        let signing_key = SigningKey::from_bytes(&[51u8; 32]);
        let public_key = encode_hex(signing_key.verifying_key().as_bytes());
        let key_hash = hash_recovery_token(&public_key);

        let old_session_id = generate_secure_id().unwrap();
        let old_browser_token = generate_browser_token().unwrap();
        let old_session = Session::new(
            "Deleted customer session".to_string(),
            "192.168.1.40".to_string(),
            current_timestamp(),
        );
        create_session_without_device(&old_session_id, &old_session, &old_browser_token).unwrap();
        {
            let txn = get_db().begin_write().unwrap();
            let record = CustomerDeviceKey {
                key_hash: key_hash.clone(),
                session_id: old_session_id.clone(),
                public_key: public_key.clone(),
                created_at: current_timestamp(),
                revoked_at: None,
                last_ip: Some("192.168.1.41".to_string()),
                last_mac: None,
                logical_device_id: None,
            };
            let encoded = serde_json::to_string(&record).unwrap();
            txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE)
                .unwrap()
                .insert(key_hash.as_str(), encoded.as_str())
                .unwrap();
            txn.commit().unwrap();
        }
        {
            let txn = get_db().begin_write().unwrap();
            revoke_customer_credentials_in_transaction(&txn, &old_session_id).unwrap();
            txn.commit().unwrap();
        }

        let new_session_id = generate_secure_id().unwrap();
        let new_browser_token = generate_browser_token().unwrap();
        let voucher_code = generate_secure_id().unwrap()[..6].to_ascii_lowercase();
        let mut new_session = Session::new(
            "New multi-device voucher session".to_string(),
            "192.168.1.50".to_string(),
            current_timestamp(),
        );
        new_session.remaining_seconds = 900;
        new_session.recovery_voucher_code = Some(voucher_code.clone());
        create_session_without_device(&new_session_id, &new_session, &new_browser_token).unwrap();

        let voucher = Voucher {
            code: voucher_code.clone(),
            price: 100.0,
            time: 900,
            used: true,
            max_devices: 2,
            customer_id: None,
            pdf_download_count: 0,
            created_at: Some(current_timestamp()),
            session_id: Some(new_session_id.clone()),
            redeemed_at: Some(current_timestamp()),
            voucher_reference: None,
        };
        let encoded = serde_json::to_string(&voucher).unwrap();
        {
            let txn = get_db().begin_write().unwrap();
            txn.open_table(VOUCHERS_TABLE)
                .unwrap()
                .insert(voucher_code.as_str(), encoded.as_str())
                .unwrap();
            txn.commit().unwrap();
        }

        let (challenge_id, challenge, _) = issue_customer_challenge(
            "join",
            &public_key,
            None,
            Some(&voucher_code),
            Some("127.0.0.1"),
        )
        .unwrap();
        let signature = encode_hex(
            &signing_key
                .sign(&signature_message("join", &challenge_id, &challenge))
                .to_bytes(),
        );
        let joined = complete_customer_challenge(
            "join",
            &challenge_id,
            &public_key,
            &signature,
            None,
            Some(&voucher_code),
            Some("192.168.1.51"),
        )
        .unwrap();

        assert_eq!(joined.session_id, new_session_id);
        assert!(joined.browser_token.is_some());
        let active_record = {
            let txn = get_db().begin_read().unwrap();
            let keys = txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE).unwrap();
            let encoded = keys.get(key_hash.as_str()).unwrap().unwrap();
            serde_json::from_str::<CustomerDeviceKey>(encoded.value()).unwrap()
        };
        assert_eq!(active_record.session_id, new_session_id);
        assert!(active_record.revoked_at.is_none());
    }

    #[test]
    fn single_device_voucher_join_only_accepts_its_registered_device_key() {
        use crate::utils::db::{
            Session, VOUCHERS_TABLE, Voucher, create_session_without_device,
            generate_browser_token, generate_secure_id, init_test_db_once,
        };

        init_test_db_once();
        let session_id = generate_secure_id().unwrap();
        let browser_token = generate_browser_token().unwrap();
        let voucher_code = generate_secure_id().unwrap()[..6].to_ascii_lowercase();
        let mut session = Session::new(
            "Single-device recovery test".to_string(),
            "192.168.1.30".to_string(),
            current_timestamp(),
        );
        session.remaining_seconds = 600;
        session.recovery_voucher_code = Some(voucher_code.clone());
        create_session_without_device(&session_id, &session, &browser_token).unwrap();

        let voucher = Voucher {
            code: voucher_code.clone(),
            price: 10.0,
            time: 600,
            used: true,
            max_devices: 1,
            customer_id: None,
            pdf_download_count: 0,
            created_at: Some(current_timestamp()),
            session_id: Some(session_id.clone()),
            redeemed_at: Some(current_timestamp()),
            voucher_reference: None,
        };
        let encoded = serde_json::to_string(&voucher).unwrap();
        {
            let txn = get_db().begin_write().unwrap();
            txn.open_table(VOUCHERS_TABLE)
                .unwrap()
                .insert(voucher_code.as_str(), encoded.as_str())
                .unwrap();
            txn.commit().unwrap();
        }

        let signing_key = SigningKey::from_bytes(&[41u8; 32]);
        let public_key = encode_hex(signing_key.verifying_key().as_bytes());
        let (register_id, register_challenge, _) = issue_customer_challenge(
            "register",
            &public_key,
            Some(&browser_token),
            None,
            Some("127.0.0.1"),
        )
        .unwrap();
        let register_signature = encode_hex(
            &signing_key
                .sign(&signature_message(
                    "register",
                    &register_id,
                    &register_challenge,
                ))
                .to_bytes(),
        );
        complete_customer_challenge(
            "register",
            &register_id,
            &public_key,
            &register_signature,
            Some(&browser_token),
            None,
            Some("127.0.0.1"),
        )
        .unwrap();

        // The original registered identity can obtain a fresh browser token
        // without depending on the AP's neighbor/MAC lookup.
        let (join_id, join_challenge, _) = issue_customer_challenge(
            "join",
            &public_key,
            None,
            Some(&voucher_code),
            Some("127.0.0.1"),
        )
        .unwrap();
        let join_signature = encode_hex(
            &signing_key
                .sign(&signature_message("join", &join_id, &join_challenge))
                .to_bytes(),
        );
        let recovered = complete_customer_challenge(
            "join",
            &join_id,
            &public_key,
            &join_signature,
            None,
            Some(&voucher_code),
            Some("192.168.1.31"),
        )
        .unwrap();
        assert!(recovered.browser_token.is_some());
        assert_eq!(recovered.session_id, session_id);

        // A different, unregistered key cannot claim the single-device voucher.
        let other_key = SigningKey::from_bytes(&[42u8; 32]);
        let other_public_key = encode_hex(other_key.verifying_key().as_bytes());
        assert!(
            issue_customer_challenge(
                "join",
                &other_public_key,
                None,
                Some(&voucher_code),
                Some("127.0.0.1")
            )
            .is_err()
        );
    }

    #[test]
    fn invalid_customer_signatures_are_rejected() {
        let signing_key = SigningKey::from_bytes(&[9u8; 32]);
        let public_key = encode_hex(signing_key.verifying_key().as_bytes());
        let message = signature_message("register", "challenge-3", "ccdd");
        let signature = signing_key.sign(&message);
        let mut signature_bytes = signature.to_bytes();
        signature_bytes[0] ^= 1;
        let signature_hex = encode_hex(&signature_bytes);

        assert!(
            !verify_customer_signature(
                &public_key,
                &signature_hex,
                "register",
                "challenge-3",
                "ccdd"
            )
            .unwrap()
        );
    }
}
