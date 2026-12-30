use crate::network::server::{Response, Server};
use crate::utils::db::{
    BROWSER_TOKENS_TABLE, CONFIG_TABLE, DEVICE_SESSIONS_TABLE, SESSIONS_TABLE, Session,
    VOUCHERS_TABLE, Voucher, current_timestamp, get_db, hash_recovery_token,
    redeem_voucher_for_customer_session,
};
use redb::{ReadableDatabase, ReadableTable};
use serde::Deserialize;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize)]
struct RedeemBody {
    code: String,
    browser_token: Option<String>,
}

fn masked_voucher_code(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    if chars.len() == 6 {
        format!("{}*{}{}*{}", chars[0], chars[2], chars[3], chars[5])
    } else {
        "*".repeat(chars.len())
    }
}

fn json_error(status: u16, message: &str, res: &mut Response) {
    res.status = status;
    res.body = serde_json::json!({ "error": message })
        .to_string()
        .into_bytes();
    res.content_type = "application/json".to_string();
}

fn json_retry_error(status: u16, message: &str, retry_after_seconds: u64, res: &mut Response) {
    res.status = status;
    res.body = serde_json::json!({
        "error": message,
        "retry_after_seconds": retry_after_seconds
    })
    .to_string()
    .into_bytes();
    res.content_type = "application/json".to_string();
}

fn is_active_multi_device_retail_voucher(
    code: &str,
    voucher: &Voucher,
    session: &Session,
    now: u64,
) -> bool {
    if code.len() != 6
        || !code
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        || voucher.code != code
        || !voucher.used
        || voucher.max_devices <= 1
    {
        return false;
    }

    let Some(session_id) = voucher.session_id.as_deref() else {
        return false;
    };
    if voucher.customer_id.as_deref().is_some_and(|customer_id| {
        session.customer_id.as_deref() != Some(customer_id)
    }) {
        return false;
    }

    let mut settled_session = session.clone();
    settled_session.settle(now);

    voucher.session_id.as_deref() == Some(session_id)
        && settled_session.recovery_voucher_code.as_deref() == Some(code)
        && settled_session.expired_at.is_none()
        && settled_session.remaining_seconds > 0
}

/// A valid, current multi-device retail voucher may enroll another device.
/// The join endpoint performs the actual signature, session, and slot checks.
fn multi_device_join_required(code: &str) -> bool {
    if code.len() != 6
        || !code
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    {
        return false;
    }

    let Ok(read_txn) = get_db().begin_read() else {
        return false;
    };

    let voucher_json = {
        let Ok(vouchers) = read_txn.open_table(VOUCHERS_TABLE) else {
            return false;
        };
        let Ok(Some(value)) = vouchers.get(code) else {
            return false;
        };
        value.value().to_string()
    };
    let Ok(voucher) = serde_json::from_str::<Voucher>(&voucher_json) else {
        return false;
    };
    let Some(session_id) = voucher.session_id.as_deref() else {
        return false;
    };

    let session_json = {
        let Ok(sessions) = read_txn.open_table(SESSIONS_TABLE) else {
            return false;
        };
        let Ok(Some(value)) = sessions.get(session_id) else {
            return false;
        };
        value.value().to_string()
    };
    let Ok(session) = serde_json::from_str::<Session>(&session_json) else {
        return false;
    };

    is_active_multi_device_retail_voucher(code, &voucher, &session, current_timestamp())
}

fn json_device_join_required(res: &mut Response) {
    res.status = 409;
    res.body = serde_json::json!({
        "ok": false,
        "code": "DEVICE_JOIN_REQUIRED",
        "error": "This voucher requires this device to join the existing customer session."
    })
    .to_string()
    .into_bytes();
    res.content_type = "application/json".to_string();
}

fn get_fail_count(client_key: &str) -> (u32, u64) {
    let db = get_db();

    if let Ok(read_txn) = db.begin_read() {
        if let Ok(table) = read_txn.open_table(CONFIG_TABLE) {
            let key = format!("redeem_fail:{}", client_key);

            if let Ok(Some(value)) = table.get(key.as_str()) {
                let parts: Vec<&str> = value.value().splitn(2, ':').collect();

                if parts.len() == 2 {
                    return (
                        parts[0].parse::<u32>().unwrap_or(0),
                        parts[1].parse::<u64>().unwrap_or(0),
                    );
                }
            }
        }
    }

    (0, 0)
}

fn set_fail_count(client_key: &str, count: u32) {
    let db = get_db();

    if let Ok(write_txn) = db.begin_write() {
        if let Ok(mut table) = write_txn.open_table(CONFIG_TABLE) {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();

            let key = format!("redeem_fail:{}", client_key);
            let value = format!("{}:{}", count, now);

            let _ = table.insert(key.as_str(), value.as_str());
        }

        let _ = write_txn.commit();
    }
}

fn clear_fail_count(client_key: &str) {
    let db = get_db();

    if let Ok(write_txn) = db.begin_write() {
        if let Ok(mut table) = write_txn.open_table(CONFIG_TABLE) {
            let key = format!("redeem_fail:{}", client_key);
            let _ = table.remove(key.as_str());
        }

        let _ = write_txn.commit();
    }
}

pub fn redeem(server: &mut Server) {
    // Read-only check for the last successfully redeemed voucher.
    server.post("/api/voucher/recovery-status", |req, res| {
        if req.body.len() > 65536 {
            json_error(413, "Payload too large", res);
            return;
        }

        let body_str = match String::from_utf8(req.body.clone()) {
            Ok(value) => value,
            Err(_) => {
                json_error(400, "Body is not valid UTF-8", res);
                return;
            }
        };

        let body: RedeemBody = match serde_json::from_str(&body_str) {
            Ok(value) => value,
            Err(_) => {
                json_error(400, "Expected JSON containing a voucher code", res);
                return;
            }
        };

        let code = body.code.trim().to_ascii_lowercase();

        if code.is_empty() || code.len() > 64 {
            json_error(400, "Invalid voucher code", res);
            return;
        }

        // Limit recovery-status lookups as well so the endpoint cannot be used
        // as an unlimited voucher-code discovery oracle.
        let status_client_key = format!("status:{}", req.ip);
        let (mut status_count, status_last_fail) = get_fail_count(&status_client_key);
        let status_now = current_timestamp();
        if status_count >= 10 && status_now.saturating_sub(status_last_fail) < 7 {
            let remaining = 7_u64
                .saturating_sub(status_now.saturating_sub(status_last_fail))
                .max(1);
            json_retry_error(
                429,
                &format!("Too many recovery checks. Try again in {remaining} seconds."),
                remaining,
                res,
            );
            return;
        }
        if status_count >= 10 {
            clear_fail_count(&status_client_key);
            status_count = 0;
        }
        set_fail_count(&status_client_key, status_count.saturating_add(1));

        let status = (|| -> Result<&'static str, String> {
            let db = get_db();
            let read_txn = db.begin_read().map_err(|e| e.to_string())?;

            let voucher = {
                let table = read_txn
                    .open_table(VOUCHERS_TABLE)
                    .map_err(|e| e.to_string())?;

                match table.get(code.as_str()).map_err(|e| e.to_string())? {
                    Some(value) => {
                        serde_json::from_str::<Voucher>(value.value()).map_err(|e| e.to_string())?
                    }
                    None => return Ok("invalid"),
                }
            };

            if !voucher.used {
                return Ok("invalid");
            }

            let Some(session_id) = voucher.session_id else {
                return Ok("invalid");
            };

            // Prefer the browser token issued after registered-device
            // authentication. The token is hashed before lookup and is never
            // stored or logged in plaintext.
            let mut recovery_logical_device_id: Option<String> = None;
            let device_verified = if let Some(token) = body.browser_token.as_deref() {
                let token = token.trim();
                if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return Ok("device_mismatch");
                }
                let token_hash = hash_recovery_token(token);
                let tokens = read_txn
                    .open_table(BROWSER_TOKENS_TABLE)
                    .map_err(|e| e.to_string())?;
                let token_session = tokens
                    .get(token_hash.as_str())
                    .map_err(|e| e.to_string())?
                    .map(|value| value.value().to_string());
                if token_session.as_deref() == Some(session_id.as_str()) {
                    recovery_logical_device_id =
                        crate::utils::customer_identity::customer_device_key_for_browser_token(&session_id, token)
                            .map_err(|error| error.to_string())?;
                    voucher.max_devices <= 1 || recovery_logical_device_id.is_some()
                } else {
                    false
                }
            } else {
                // MAC is only a lookup hint. The original used voucher is still
                // required, and multi-device recovery must match an existing
                // registered key for this same session.
                let Some(mac) = crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip) else {
                    return Ok("device_unverified");
                };
                let normalized_mac = mac.replace('-', ":").trim().to_ascii_lowercase();
                let devices = read_txn
                    .open_table(DEVICE_SESSIONS_TABLE)
                    .map_err(|e| e.to_string())?;
                let associated_session = devices
                    .get(normalized_mac.as_str())
                    .map_err(|e| e.to_string())?
                    .map(|value| value.value().to_string());
                if voucher.max_devices <= 1 {
                    associated_session.as_deref() == Some(session_id.as_str())
                } else if associated_session
                    .as_deref()
                    .is_some_and(|associated| associated != session_id)
                {
                    false
                } else {
                    recovery_logical_device_id =
                        crate::utils::customer_identity::logical_device_identity_for_mac_in_read_transaction(
                            &read_txn,
                            &session_id,
                            &normalized_mac,
                        )
                        .map_err(|error| error.to_string())?;
                    recovery_logical_device_id.is_some()
                }
            };
            if !device_verified {
                return Ok("device_mismatch");
            }

            let session_json = {
                let table = read_txn
                    .open_table(SESSIONS_TABLE)
                    .map_err(|e| e.to_string())?;

                table
                    .get(session_id.as_str())
                    .map_err(|e| e.to_string())?
                    .map(|value| value.value().to_string())
            };

            let Some(session_json) = session_json else {
                return Ok("invalid");
            };

            let mut session: Session =
                serde_json::from_str(&session_json).map_err(|e| e.to_string())?;

            // Only the current recovery credential remains valid.
            if session.recovery_voucher_code.as_deref() != Some(code.as_str()) {
                return Ok("superseded");
            }

            session.settle(current_timestamp());
            if session.expired_at.is_some() || session.remaining_seconds == 0 {
                return Ok("expired");
            }

            // Multi-device recovery is evaluated for the device presenting
            // the token, not against the aggregate shared-session connection.
            // Another registered phone may remain online without blocking this
            // phone from restoring its own authorization.
            if voucher.max_devices > 1 {
                let Some(device_key_hash) = recovery_logical_device_id else {
                    return Ok("device_mismatch");
                };
                if crate::utils::wifi_monitor::is_device_active(&session_id, &device_key_hash) {
                    return Ok("pending");
                }
                // The shared seven-minute timer is only for automatic pause.
                // A registered phone may recover as soon as its own inactivity
                // has been observed, or after the shared session is paused.
                if !session.paused
                    && crate::utils::wifi_monitor::device_disconnected_at(
                        &session_id,
                        &device_key_hash,
                    )
                    .is_none()
                {
                    return Ok("pending");
                }
                return Ok("recoverable");
            }

            // Single-device legacy recovery continues to use the shared
            // session's disconnect state.
            if session.wifi_connected || session.disconnected_at.is_none() {
                return Ok("pending");
            }
            if !crate::utils::db::session_recovery_grace_elapsed(&session, status_now) {
                return Ok("pending");
            }

            Ok("recoverable")
        })();

        match status {
            Ok(recovery_status) => {
                res.status = 200;
                res.body = serde_json::json!({
                    "recoverable": recovery_status == "recoverable",
                    "status": recovery_status
                })
                .to_string()
                .into_bytes();
                res.content_type = "application/json".to_string();
            }
            Err(error) => {
                crate::debug_println!("Voucher recovery status check failed: {}", error);
                json_error(500, "Could not check voucher recovery status", res);
            }
        }
    });

    server.post("/api/redeem", |req, res| {
        if req.body.len() > 65536 {
            json_error(413, "Payload too large", res);
            return;
        }

        let body_str = match String::from_utf8(req.body.clone()) {
            Ok(value) => value,
            Err(_) => {
                json_error(400, "Body is not valid UTF-8", res);
                return;
            }
        };

        let body: RedeemBody = match serde_json::from_str(&body_str) {
            Ok(value) => value,
            Err(_) => {
                json_error(400, "Expected JSON containing a voucher code and browser token", res);
                return;
            }
        };

        let code = body.code.trim().to_ascii_lowercase();
        if code.is_empty() || code.len() > 64 {
            json_error(400, "Invalid voucher code", res);
            return;
        }

        // Rate-limit by client IP. The server-derived MAC is only supporting
        // evidence for recovering an already-used voucher on its original device.
        let client_key = req.ip.clone();
        let (mut fail_count, last_fail_ts) = get_fail_count(&client_key);
        let now = current_timestamp();

        if fail_count >= 5 {
            if now.saturating_sub(last_fail_ts) < 7 {
                let remaining = 7_u64.saturating_sub(now.saturating_sub(last_fail_ts)).max(1);
                json_retry_error(
                    429,
                    &format!("Too many failed attempts. Try again in {remaining} seconds."),
                    remaining,
                    res,
                );
                return;
            }
            clear_fail_count(&client_key);
            fail_count = 0;
        }

        let device_mac = crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip)
            .map(|mac| mac.replace('-', ":").to_ascii_lowercase());
        match redeem_voucher_for_customer_session(
            code.as_str(),
            body.browser_token.as_deref(),
            device_mac.as_deref(),
        ) {
            Ok((session_id, session, credited, new_browser_token)) => {
                if let Some(token) = new_browser_token.as_deref() {
                    if let Ok(Some(logical_device_id)) =
                        crate::utils::customer_identity::customer_device_key_for_browser_token(
                            &session_id,
                            token,
                        )
                    {
                        crate::utils::wifi_monitor::record_device_activity(
                            &session_id,
                            &logical_device_id,
                        );
                    }
                }
                if let Err(error) =
                    crate::utils::customer_identity::refresh_customer_session_authorization(&session_id)
                {
                    crate::debug_eprintln!("Could not refresh customer device internet authorization after voucher operation: {error}");
                }
                // Read the committed voucher record so its persistent, non-redeemable
                // audit reference is available. Never include the actual code in logs.
                let voucher_details = (|| {
                    let read_txn = get_db().begin_read().ok()?;
                    let table = read_txn.open_table(VOUCHERS_TABLE).ok()?;
                    let value = table.get(code.as_str()).ok()??;
                    serde_json::from_str::<Voucher>(value.value()).ok()
                })();
                let masked_code = masked_voucher_code(code.as_str());
                let voucher_record_ref = voucher_details
                    .as_ref()
                    .and_then(|voucher| voucher.voucher_reference.as_deref())
                    .unwrap_or("unknown");
                let voucher_duration = voucher_details
                    .as_ref()
                    .map(|voucher| voucher.time.to_string())
                    .unwrap_or_else(|| "unknown".into());
                let voucher_price = voucher_details
                    .as_ref()
                    .map(|voucher| format!("{:.2}", voucher.price))
                    .unwrap_or_else(|| "unknown".into());
                let credited_seconds = if credited { voucher_duration.as_str() } else { "0" };
                let log_context = format!(
                    "session_id={session_id}; voucher_record_ref={voucher_record_ref}; voucher_code_masked={masked_code}; voucher_duration_seconds={voucher_duration}; voucher_price={voucher_price}; credited_seconds={credited_seconds}; recovery_only={}",
                    !credited
                );
                crate::utils::system_logs::log_event(
                    "Info",
                    "Voucher events",
                    if credited { "Voucher redeemed" } else { "Voucher recovery successful" },
                    "redeem",
                    "Success",
                    if credited { "Voucher credit added to customer session" } else { "Customer session recovered using a previously redeemed voucher" },
                    Some(&log_context),
                );
                clear_fail_count(&client_key);
                let now = current_timestamp();

                crate::debug_println!(
                    "Voucher operation completed for customer session {}, credited={}",
                    session_id,
                    credited
                );

                res.status = 200;
                res.body = serde_json::json!({
                    "ok": true,
                    "session_id": session_id,
                    "browser_token": new_browser_token,
                    "name": session.name,
                    "ip": req.ip,
                    "paused": session.paused,
                    "pause_attempts": session.pause_attempts,
                    "pause_day": session.pause_day,
                    "remaining_seconds": session.remaining_seconds,
                    "status": session.status(now),
                    "now": now,
                    "credited": credited,
                    "recovered": !credited
                })
                .to_string()
                .into_bytes();
                res.content_type = "application/json".to_string();
            }
            Err(error) => {
                crate::utils::system_logs::log_event("Warning", "Voucher events", "Voucher operation failed", "redeem", "Rejected", "Voucher redemption or recovery was rejected", None);
                // Count every failed redemption or recovery attempt, not only
                // unknown voucher codes. This also slows guessing valid codes
                // that belong to another device.
                set_fail_count(&client_key, fail_count.saturating_add(1));
                if multi_device_join_required(code.as_str()) {
                    // Do not treat an unregistered browser token as a failed
                    // same-device recovery. A multi-device retail voucher
                    // must continue through the signed device-join endpoint.
                    json_device_join_required(res);
                    return;
                }
                if error == "Voucher not found" {
                    json_error(404, "Voucher not found", res);
                } else if error == "Voucher recovery requires a disconnected session" {
                    json_error(
                        409,
                        "Your session is still connected. No recovery is needed.",
                        res,
                    );
                } else if error == "Voucher recovery grace period has not elapsed" {
                    json_error(
                        409,
                        "Please wait until the disconnect grace period has elapsed before recovering your session.",
                        res,
                    );
                } else if error == "Voucher session expired"
                    || error == "Original voucher session not found"
                {
                    json_error(
                        409,
                        "Your previous voucher could not be recovered. Your session has expired. Please purchase a new voucher or insert coins.",
                        res,
                    );
                } else if error == "Browser token is not recognized"
                    || error == "A valid browser token is required"
                {
                    json_error(401, "Your customer session could not be verified. Refresh the page and try again.", res);
                } else if error == "Voucher belongs to a different customer"
                    || error == "Original device association could not be verified"
                    || error == "Voucher recovery is only available from the originally registered device"
                {
                    json_error(403, "This voucher can only recover the session from its originally registered device.", res);
                } else {
                    crate::debug_println!("Voucher operation failed: {}", error);
                    json_error(409, "Could not recover or redeem this voucher for the current session.", res);
                }
            }
        }
    });
}

#[cfg(test)]
mod device_join_handoff_tests {
    use super::is_active_multi_device_retail_voucher;
    use crate::utils::db::{Session, Voucher};

    fn sample_voucher(max_devices: u64) -> Voucher {
        Voucher {
            code: "3mc1g7".to_string(),
            price: 100.0,
            time: 7 * 24 * 60 * 60,
            used: true,
            max_devices,
            customer_id: None,
            pdf_download_count: 0,
            created_at: Some(1_000),
            session_id: Some("shared-session".to_string()),
            redeemed_at: Some(1_000),
            voucher_reference: None,
        }
    }

    fn sample_session(now: u64) -> Session {
        let mut session = Session::new(String::new(), "192.0.2.10".to_string(), now);
        session.remaining_seconds = 600;
        session.recovery_voucher_code = Some("3mc1g7".to_string());
        session
    }

    #[test]
    fn only_current_active_multi_device_retail_voucher_requests_join() {
        let now = 1_000;
        let session = sample_session(now);
        assert!(is_active_multi_device_retail_voucher(
            "3mc1g7",
            &sample_voucher(2),
            &session,
            now
        ));
        assert!(!is_active_multi_device_retail_voucher(
            "3mc1g7",
            &sample_voucher(1),
            &session,
            now
        ));

        let mut unused = sample_voucher(2);
        unused.used = false;
        assert!(!is_active_multi_device_retail_voucher(
            "3mc1g7", &unused, &session, now
        ));

        let mut superseded = session.clone();
        superseded.recovery_voucher_code = Some("other1".to_string());
        assert!(!is_active_multi_device_retail_voucher(
            "3mc1g7",
            &sample_voucher(2),
            &superseded,
            now
        ));

        let mut expired = sample_session(now);
        expired.remaining_seconds = 0;
        assert!(!is_active_multi_device_retail_voucher(
            "3mc1g7",
            &sample_voucher(2),
            &expired,
            now
        ));

        assert!(!is_active_multi_device_retail_voucher(
            "coin123",
            &sample_voucher(2),
            &session,
            now
        ));
    }
}
