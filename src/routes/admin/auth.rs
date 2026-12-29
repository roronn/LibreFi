use crate::network::server::{Request, Response, Server};
use crate::utils::db::{
    ADMIN_AUTH_TABLE, ADMIN_SESSIONS_TABLE, CONFIG_TABLE, generate_secure_id, get_db,
};
use crate::utils::network_config::active_network_config;
use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use base64::Engine;
use redb::{ReadableDatabase, ReadableTable};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

const SESSION_SECONDS: u64 = 12 * 60 * 60;
const SESSION_COOKIE: &str = "librefi_admin_session";

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn is_in_subnet(client_ip: std::net::Ipv4Addr, subnet_ip: &str, netmask: &str) -> bool {
    let Ok(subnet_ip) = subnet_ip.parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    let Ok(netmask) = netmask.parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    let mask = u32::from(netmask);
    (u32::from(client_ip) & mask) == (u32::from(subnet_ip) & mask)
}

fn is_allowed_admin_ip(ip: &str) -> bool {
    if ip == "127.0.0.1" || ip == "::1" {
        return true;
    }

    let Ok(client_ip) = ip.parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    let config = active_network_config();

    is_in_subnet(client_ip, &config.portal_ip, &config.lan_netmask)
        || is_in_subnet(client_ip, &config.management_ip, &config.management_netmask)
}

fn is_allowed_admin_setup_ip(ip: &str) -> bool {
    if ip == "127.0.0.1" || ip == "::1" {
        return true;
    }
    let Ok(client_ip) = ip.parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    let config = active_network_config();
    is_in_subnet(client_ip, &config.management_ip, &config.management_netmask)
}

const LOGIN_FAILURE_WINDOW_SECONDS: u64 = 60;

fn login_block_seconds(failures: u32) -> u64 {
    match failures {
        0..=4 => 0,
        5..=7 => 30,
        8..=11 => 120,
        _ => 300,
    }
}

fn login_throttle_state(ip: &str) -> (u32, u64, u64) {
    let key = format!("admin_login_fail:{ip}");
    let db = get_db();
    let Ok(txn) = db.begin_read() else {
        return (0, 0, 0);
    };
    let Ok(table) = txn.open_table(CONFIG_TABLE) else {
        return (0, 0, 0);
    };
    let Some(value) = table.get(key.as_str()).ok().flatten() else {
        return (0, 0, 0);
    };
    let parts: Vec<&str> = value.value().splitn(3, ':').collect();
    if parts.len() != 3 {
        return (0, 0, 0);
    }
    (
        parts[0].parse().unwrap_or(0),
        parts[1].parse().unwrap_or(0),
        parts[2].parse().unwrap_or(0),
    )
}

fn record_login_failure(ip: &str) -> u64 {
    let now = now();
    let key = format!("admin_login_fail:{ip}");
    let mut retry_after = 0;

    if let Ok(txn) = get_db().begin_write() {
        if let Ok(mut table) = txn.open_table(CONFIG_TABLE) {
            let (previous, last_failure, previous_blocked_until) = table
                .get(key.as_str())
                .ok()
                .flatten()
                .map(|value| {
                    let parts: Vec<&str> = value.value().splitn(3, ':').collect();
                    if parts.len() != 3 {
                        return (0, 0, 0);
                    }
                    (
                        parts[0].parse::<u32>().unwrap_or(0),
                        parts[1].parse::<u64>().unwrap_or(0),
                        parts[2].parse::<u64>().unwrap_or(0),
                    )
                })
                .unwrap_or((0, 0, 0));

            let failures = if now.saturating_sub(last_failure) > LOGIN_FAILURE_WINDOW_SECONDS {
                1
            } else {
                previous.saturating_add(1)
            };
            let block_seconds = login_block_seconds(failures);
            let blocked_until = if block_seconds == 0 {
                previous_blocked_until
            } else {
                now.saturating_add(block_seconds)
            };
            let value = format!("{failures}:{now}:{blocked_until}");
            let _ = table.insert(key.as_str(), value.as_str());
            retry_after = blocked_until.saturating_sub(now);
        }
        let _ = txn.commit();
    }

    retry_after
}

fn clear_login_failures(ip: &str) {
    let key = format!("admin_login_fail:{ip}");
    if let Ok(txn) = get_db().begin_write() {
        if let Ok(mut table) = txn.open_table(CONFIG_TABLE) {
            let _ = table.remove(key.as_str());
        }
        let _ = txn.commit();
    }
}

fn is_same_origin(req: &Request) -> bool {
    let Some(origin) = req.headers.get("origin") else {
        return false;
    };
    let Some(host) = req.headers.get("host") else {
        return false;
    };
    let authority = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"));
    authority
        .map(|value| !value.contains('/') && value.eq_ignore_ascii_case(host))
        .unwrap_or(false)
}

fn json_response(res: &mut Response, status: u16, value: Value) {
    res.status = status;
    res.body =
        serde_json::to_vec(&value).unwrap_or_else(|_| b"{\"error\":\"Response error\"}".to_vec());
    res.content_type = "application/json".to_string();
}

fn password_hash(password: &str) -> Result<String, String> {
    let random = generate_secure_id()?;
    let salt = SaltString::encode_b64(&random.as_bytes()[..32])
        .map_err(|_| "Unable to generate password salt".to_string())?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| "Unable to secure password".to_string())
}

fn verify_password(password: &str, encoded: &str) -> bool {
    PasswordHash::new(encoded)
        .ok()
        .map(|hash| {
            Argon2::default()
                .verify_password(password.as_bytes(), &hash)
                .is_ok()
        })
        .unwrap_or(false)
}

fn stored_password_hash() -> Option<String> {
    let db = get_db();
    let txn = db.begin_read().ok()?;
    let table = txn.open_table(ADMIN_AUTH_TABLE).ok()?;
    table
        .get("password_hash")
        .ok()
        .flatten()
        .map(|v| v.value().to_string())
}

fn token_hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn request_token(req: &Request) -> Option<String> {
    req.headers.get("cookie")?.split(';').find_map(|part| {
        let (name, value) = part.trim().split_once('=')?;
        (name == SESSION_COOKIE && !value.is_empty()).then(|| value.to_string())
    })
}

pub fn is_authenticated(req: &Request) -> bool {
    if !is_allowed_admin_ip(&req.ip) {
        return false;
    }
    let Some(token) = request_token(req) else {
        return false;
    };
    let key = token_hash(&token);
    let db = get_db();
    let Ok(txn) = db.begin_read() else {
        return false;
    };
    let Ok(table) = txn.open_table(ADMIN_SESSIONS_TABLE) else {
        return false;
    };
    table
        .get(key.as_str())
        .ok()
        .flatten()
        .and_then(|record| record.value().parse::<u64>().ok())
        .map(|expires| expires > now())
        .unwrap_or(false)
}

fn issue_session(res: &mut Response) -> Result<(), String> {
    let token = generate_secure_id()?;
    let key = token_hash(&token);
    let expires = now().saturating_add(SESSION_SECONDS);
    let db = get_db();
    let txn = db
        .begin_write()
        .map_err(|_| "Unable to create admin session")?;
    {
        let mut table = txn
            .open_table(ADMIN_SESSIONS_TABLE)
            .map_err(|_| "Unable to create admin session")?;
        table
            .insert(key.as_str(), expires.to_string().as_str())
            .map_err(|_| "Unable to create admin session")?;
    }
    txn.commit().map_err(|_| "Unable to save admin session")?;
    res.headers.insert(
        "Set-Cookie".to_string(),
        format!(
            "{SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={SESSION_SECONDS}"
        ),
    );
    Ok(())
}

fn clear_cookie(res: &mut Response) {
    res.headers.insert(
        "Set-Cookie".to_string(),
        format!("{SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"),
    );
}

fn create_password_once(encoded: &str) -> Result<bool, String> {
    let db = get_db();
    let txn = db
        .begin_write()
        .map_err(|_| "Unable to save admin password")?;
    let created;
    {
        let mut table = txn
            .open_table(ADMIN_AUTH_TABLE)
            .map_err(|_| "Unable to save admin password")?;
        if table
            .get("password_hash")
            .map_err(|_| "Unable to read admin password")?
            .is_some()
        {
            created = false;
        } else {
            table
                .insert("password_hash", encoded)
                .map_err(|_| "Unable to save admin password")?;
            created = true;
        }
    }
    txn.commit().map_err(|_| "Unable to save admin password")?;
    Ok(created)
}

fn update_password_and_revoke_sessions(encoded: &str) -> Result<(), String> {
    let db = get_db();
    let txn = db
        .begin_write()
        .map_err(|_| "Unable to update admin password")?;
    {
        let mut table = txn
            .open_table(ADMIN_AUTH_TABLE)
            .map_err(|_| "Unable to update admin password")?;
        table
            .insert("password_hash", encoded)
            .map_err(|_| "Unable to update admin password")?;
    }
    {
        let mut table = txn
            .open_table(ADMIN_SESSIONS_TABLE)
            .map_err(|_| "Unable to revoke admin sessions")?;
        let keys: Vec<String> = table
            .iter()
            .map_err(|_| "Unable to read admin sessions")?
            .filter_map(|entry| entry.ok().map(|(key, _)| key.value().to_string()))
            .collect();
        for key in keys {
            table
                .remove(key.as_str())
                .map_err(|_| "Unable to revoke admin sessions")?;
        }
    }
    txn.commit()
        .map_err(|_| "Unable to update admin password")?;
    Ok(())
}

/// Explicit local-console recovery command. Changes only the Admin password hash
/// and removes Admin sessions; customer, voucher, vendo and sales data are untouched.
pub fn reset_admin_password(password: &str) -> Result<(), String> {
    if !valid_password(password) {
        return Err("Password must be 12 to 128 characters".to_string());
    }
    let encoded = password_hash(password)?;
    update_password_and_revoke_sessions(&encoded)
}

#[derive(Deserialize)]
struct PasswordPayload {
    password: String,
}
#[derive(Deserialize)]
struct ChangePasswordPayload {
    current_password: String,
    new_password: String,
}

fn read_json<T: for<'de> Deserialize<'de>>(req: &Request) -> Result<T, &'static str> {
    serde_json::from_slice(&req.body).map_err(|_| "Invalid request body")
}

fn valid_password(password: &str) -> bool {
    password.chars().count() >= 12 && password.chars().count() <= 128
}

pub fn handle_auth(server: &mut Server) {
    server.get("/api/admin/auth/status", |req, res| {
        if !is_allowed_admin_ip(&req.ip) {
            json_response(res, 403, serde_json::json!({"error":"Admin access is restricted to the local device and LibreFi LAN"}));
            return;
        }
        json_response(res, 200, serde_json::json!({
            "setup_required": stored_password_hash().is_none(),
            "authenticated": is_authenticated(req)
        }));
    });

    server.post("/api/admin/auth/setup", |req, res| {
        if !is_same_origin(req) {
            json_response(res, 403, serde_json::json!({"error":"Admin requests must come from the same origin"}));
            return;
        }
        if !is_allowed_admin_setup_ip(&req.ip) {
            json_response(res, 403, serde_json::json!({"error":"Initial Admin setup is available only from the management network or local console"}));
            return;
        }
        let payload: PasswordPayload = match read_json(req) {
            Ok(value) => value,
            Err(error) => { json_response(res, 400, serde_json::json!({"error":error})); return; }
        };
        if !valid_password(&payload.password) {
            json_response(res, 400, serde_json::json!({"error":"Password must be 12 to 128 characters"}));
            return;
        }
        let encoded = match password_hash(&payload.password) {
            Ok(value) => value,
            Err(error) => { json_response(res, 500, serde_json::json!({"error":error})); return; }
        };
        match create_password_once(&encoded) {
            Ok(true) => {}
            Ok(false) => {
                json_response(res, 409, serde_json::json!({"error":"Admin password is already configured"}));
                return;
            }
            Err(error) => {
                json_response(res, 500, serde_json::json!({"error":error}));
                return;
            }
        }
        match issue_session(res) {
            Ok(()) => json_response(res, 201, serde_json::json!({"ok":true})),
            Err(error) => json_response(res, 500, serde_json::json!({"error":error})),
        }
    });

    server.post("/api/admin/auth/login", |req, res| {
        if !is_same_origin(req) {
            json_response(res, 403, serde_json::json!({"error":"Admin requests must come from the same origin"}));
            return;
        }
        if !is_allowed_admin_ip(&req.ip) {
            json_response(res, 403, serde_json::json!({"error":"Admin access is restricted to the local device and LibreFi LAN"}));
            return;
        }
        let (_, _, blocked_until) = login_throttle_state(&req.ip);
        if blocked_until > now() {
            let retry = blocked_until.saturating_sub(now());
            res.headers.insert("Retry-After".to_string(), retry.to_string());
            json_response(res, 429, serde_json::json!({
                "error": "Too many failed Admin login attempts. Please wait before trying again.",
                "retry_after_seconds": retry
            }));
            return;
        }
        let payload: PasswordPayload = match read_json(req) {
            Ok(value) => value,
            Err(error) => { json_response(res, 400, serde_json::json!({"error":error})); return; }
        };
        let Some(encoded) = stored_password_hash() else {
            json_response(res, 409, serde_json::json!({"error":"Admin setup is required"}));
            return;
        };
        if !verify_password(&payload.password, &encoded) {
            let retry = record_login_failure(&req.ip);
            crate::utils::system_logs::log_event("Warning", "Admin and security", "Admin login failed", "admin_auth", "Rejected", "Admin login rejected: incorrect password", None);
            if retry > 0 {
                res.headers.insert("Retry-After".to_string(), retry.to_string());
                json_response(res, 429, serde_json::json!({
                    "error": "Too many failed Admin login attempts. Please wait before trying again.",
                    "retry_after_seconds": retry
                }));
            } else {
                json_response(res, 401, serde_json::json!({"error":"Incorrect admin password"}));
            }
            return;
        }
        clear_login_failures(&req.ip);
        match issue_session(res) {
            Ok(()) => { crate::utils::system_logs::log_event("Info", "Admin and security", "Admin login successful", "admin_auth", "Success", "Admin authenticated successfully", None); json_response(res, 200, serde_json::json!({"ok":true})) },
            Err(error) => json_response(res, 500, serde_json::json!({"error":error})),
        }
    });

    server.post("/api/admin/auth/logout", |req, res| {
        if !is_same_origin(req) {
            json_response(
                res,
                403,
                serde_json::json!({"error":"Admin requests must come from the same origin"}),
            );
            return;
        }
        if !is_authenticated(req) {
            json_response(
                res,
                401,
                serde_json::json!({"error":"Admin login required"}),
            );
            return;
        }
        if let Some(token) = request_token(req) {
            let key = token_hash(&token);
            let db = get_db();
            if let Ok(txn) = db.begin_write() {
                if let Ok(mut table) = txn.open_table(ADMIN_SESSIONS_TABLE) {
                    let _ = table.remove(key.as_str());
                }
                let _ = txn.commit();
            }
        }
        clear_cookie(res);
        crate::utils::system_logs::log_event(
            "Info",
            "Admin and security",
            "Admin logout",
            "admin_auth",
            "Success",
            "Admin session ended",
            None,
        );
        json_response(res, 200, serde_json::json!({"ok":true}));
    });

    server.post("/api/admin/auth/change-password", |req, res| {
        if !is_same_origin(req) {
            json_response(
                res,
                403,
                serde_json::json!({"error":"Admin requests must come from the same origin"}),
            );
            return;
        }
        if !is_authenticated(req) {
            json_response(
                res,
                401,
                serde_json::json!({"error":"Admin login required"}),
            );
            return;
        }
        let payload: ChangePasswordPayload = match read_json(req) {
            Ok(value) => value,
            Err(error) => {
                json_response(res, 400, serde_json::json!({"error":error}));
                return;
            }
        };
        let Some(encoded) = stored_password_hash() else {
            json_response(
                res,
                409,
                serde_json::json!({"error":"Admin setup is required"}),
            );
            return;
        };
        if !verify_password(&payload.current_password, &encoded) {
            json_response(
                res,
                401,
                serde_json::json!({"error":"Current password is incorrect"}),
            );
            return;
        }
        if !valid_password(&payload.new_password) {
            json_response(
                res,
                400,
                serde_json::json!({"error":"New password must be 12 to 128 characters"}),
            );
            return;
        }
        let new_hash = match password_hash(&payload.new_password) {
            Ok(value) => value,
            Err(error) => {
                json_response(res, 500, serde_json::json!({"error":error}));
                return;
            }
        };
        if let Err(error) = update_password_and_revoke_sessions(&new_hash) {
            json_response(res, 500, serde_json::json!({"error":error}));
            return;
        }
        match issue_session(res) {
            Ok(()) => json_response(res, 200, serde_json::json!({"ok":true})),
            Err(error) => json_response(res, 500, serde_json::json!({"error":error})),
        }
    });
}

pub fn parse_admin_payload(req: &Request) -> Result<String, (u16, Vec<u8>)> {
    if !is_allowed_admin_ip(&req.ip) {
        return Err((
            403,
            b"{\"error\":\"Admin access is restricted to the local device and LibreFi LAN\"}"
                .to_vec(),
        ));
    }
    if !is_authenticated(req) {
        return Err((401, b"{\"error\":\"Admin login required\"}".to_vec()));
    }
    if req.method != "get" && !is_same_origin(req) {
        return Err((
            403,
            b"{\"error\":\"Admin requests must come from the same origin\"}".to_vec(),
        ));
    }

    let json = if req.body.is_empty() {
        let encoded = req
            .query
            .split('&')
            .find_map(|param| param.strip_prefix("payload="))
            .ok_or_else(|| (400, b"{\"error\":\"Missing admin payload\"}".to_vec()))?;
        let encoded = encoded
            .replace("%2B", "+")
            .replace("%2F", "/")
            .replace("%3D", "=");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| (400, b"{\"error\":\"Invalid admin query payload\"}".to_vec()))?;
        String::from_utf8(decoded).map_err(|_| {
            (
                400,
                b"{\"error\":\"Admin payload is not valid UTF-8\"}".to_vec(),
            )
        })?
    } else {
        String::from_utf8(req.body.clone()).map_err(|_| {
            (
                400,
                b"{\"error\":\"Admin request body is not valid UTF-8\"}".to_vec(),
            )
        })?
    };
    serde_json::from_str::<Value>(&json)
        .map_err(|_| (400, b"{\"error\":\"Invalid JSON admin payload\"}".to_vec()))?;
    Ok(json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn argon2_password_hash_verifies_only_the_correct_password() {
        let encoded = password_hash("a-long-test-password-123").unwrap();
        assert_ne!(encoded, "a-long-test-password-123");
        assert!(verify_password("a-long-test-password-123", &encoded));
        assert!(!verify_password("a-different-password", &encoded));
    }

    #[test]
    fn admin_ip_allows_management_and_librefi_lan_subnets_only() {
        let management_mask = "255.255.255.0";
        let customer_mask = "255.255.255.0";

        assert!(is_in_subnet(
            "192.168.1.2".parse().unwrap(),
            "192.168.1.1",
            management_mask
        ));
        assert!(is_in_subnet(
            "10.0.0.25".parse().unwrap(),
            "10.0.0.1",
            customer_mask
        ));
        assert!(!is_in_subnet(
            "10.40.0.25".parse().unwrap(),
            "192.168.1.1",
            management_mask
        ));
        assert!(!is_in_subnet(
            "10.40.0.25".parse().unwrap(),
            "10.0.0.1",
            customer_mask
        ));
    }

    #[test]
    fn login_throttle_escalates_after_repeated_failures() {
        assert_eq!(login_block_seconds(1), 0);
        assert_eq!(login_block_seconds(4), 0);
        assert_eq!(login_block_seconds(5), 30);
        assert_eq!(login_block_seconds(8), 120);
        assert_eq!(login_block_seconds(12), 300);
    }

    #[test]
    fn same_origin_check_rejects_cross_site_requests() {
        let mut headers = HashMap::new();
        headers.insert("origin".to_string(), "http://10.0.0.1".to_string());
        headers.insert("host".to_string(), "10.0.0.1".to_string());
        let request = Request {
            body: Vec::new(),
            method: "post".to_string(),
            ip: "10.0.0.2".to_string(),
            query: String::new(),
            headers: headers.clone(),
        };
        assert!(is_same_origin(&request));

        headers.insert("origin".to_string(), "http://attacker.example".to_string());
        let request = Request {
            body: Vec::new(),
            method: "post".to_string(),
            ip: "10.0.0.2".to_string(),
            query: String::new(),
            headers,
        };
        assert!(!is_same_origin(&request));
    }

    #[test]
    fn admin_api_rejects_requests_without_a_session_cookie() {
        crate::utils::db::init_test_db_once();
        let request = Request {
            body: b"{}".to_vec(),
            method: "get".to_string(),
            ip: "127.0.0.1".to_string(),
            query: String::new(),
            headers: HashMap::new(),
        };
        let result = parse_admin_payload(&request);
        assert!(matches!(result, Err((401, _))));
    }
}
