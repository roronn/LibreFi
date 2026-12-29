use crate::network::server::Server;
use crate::utils::db::{
    DEVICE_SESSIONS_TABLE, SESSIONS_TABLE, VOUCHERS_TABLE, Voucher, current_timestamp, get_db,
};
use redb::{ReadableDatabase, ReadableTable};
use serde::{Deserialize, Serialize};

use super::auth::parse_admin_payload;

#[derive(serde::Deserialize, Default)]
struct GetUsersPayload {
    page: Option<usize>,
}

#[derive(Serialize, Clone)]
struct UserDevice {
    ip: Option<String>,
    mac: Option<String>,
    active_key: bool,
}

#[derive(Deserialize)]
struct CustomerDeviceKeyRecord {
    session_id: String,
    #[serde(default)]
    revoked_at: Option<u64>,
    #[serde(default)]
    last_ip: Option<String>,
    #[serde(default)]
    last_mac: Option<String>,
}

#[derive(Serialize, Clone)]
struct UserWithMac {
    mac: String,
    session_id: String,
    name: String,
    ip: String,
    paused: bool,
    pause_attempts: u8,
    pause_day: u32,
    remaining_seconds: u64,
    voucher_codes: Vec<String>,
    devices: Vec<UserDevice>,
    active_device_keys: usize,
}

#[derive(Serialize)]
struct UsersListResponse {
    ok: bool,
    users: Vec<UserWithMac>,
    total_pages: usize,
    current_page: usize,
}

pub fn handle_users(server: &mut Server) {
    server.delete("/api/admin/users", |req, res| {
        #[derive(serde::Deserialize)]
        struct DeleteUserPayload {
            session_id: String,
        }

        let json = match parse_admin_payload(req) {
            Ok(json) => json,
            Err((status, body)) => {
                res.status = status;
                res.body = body;
                res.content_type = "application/json".to_string();
                return;
            }
        };
        let payload: DeleteUserPayload = match serde_json::from_str::<DeleteUserPayload>(&json) {
            Ok(payload) if !payload.session_id.trim().is_empty() => payload,
            _ => {
                res.status = 400;
                res.body = br#"{"ok":false,"error":"Invalid session_id"}"#.to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };

        match crate::utils::db::mark_vendo_reservation_closing_for_session(&payload.session_id) {
            Ok(true) => {
                res.status = 409;
                res.body = serde_json::json!({
                    "ok": false,
                    "pending_payment_drain": true,
                    "error": "The vendo is closing this reservation and syncing accepted coins. Retry deletion after the vendo confirms the payment queue is empty."
                }).to_string().into_bytes();
                res.content_type = "application/json".to_string();
                return;
            }
            Ok(false) => {}
            Err(error) => {
                res.status = 500;
                res.body = serde_json::json!({"ok": false, "error": error}).to_string().into_bytes();
                res.content_type = "application/json".to_string();
                return;
            }
        }

        match crate::utils::db::delete_customer_session(&payload.session_id) {
            Ok(()) => {
                res.status = 200;
                res.body = br#"{"ok":true}"#.to_vec();
            }
            Err(error) => {
                res.status = if error == "Customer session not found" {
                    404
                } else {
                    500
                };
                res.body = serde_json::json!({"ok":false,"error":error})
                    .to_string()
                    .into_bytes();
            }
        }
        res.content_type = "application/json".to_string();
    });

    server.get("/api/admin/users", |req, res| {
        let json = match parse_admin_payload(req) {
            Ok(j) => j,
            Err((status, body)) => {
                res.status = status;
                res.body = body;
                res.content_type = String::from("application/json");
                return;
            }
        };

        let payload: GetUsersPayload = serde_json::from_str(&json).unwrap_or_default();
        let page = payload.page.unwrap_or(1).max(1);
        let limit = 10;
        let now = current_timestamp();
        let db = get_db();
        let mut all_users = Vec::new();

        if let Ok(read_txn) = db.begin_read() {
            if let (Ok(devices), Ok(sessions)) = (
                read_txn.open_table(DEVICE_SESSIONS_TABLE),
                read_txn.open_table(SESSIONS_TABLE),
            ) {
                // Device mappings are optional metadata, not the source of
                // truth for customer identity. Browser-token sessions may
                // legitimately have no MAC mapping (including the demo flow).
                let mut mac_by_session = std::collections::HashMap::new();
                let mut devices_by_session: std::collections::HashMap<String, Vec<UserDevice>> =
                    std::collections::HashMap::new();
                let mut active_keys_by_session: std::collections::HashMap<String, usize> =
                    std::collections::HashMap::new();
                if let Ok(iter) = devices.iter() {
                    for item in iter {
                        let Ok((mac, session_id)) = item else {
                            continue;
                        };
                        let session_id = session_id.value().to_string();
                        let mac = mac.value().to_string();
                        mac_by_session
                            .entry(session_id.clone())
                            .or_insert_with(|| mac.clone());
                        devices_by_session
                            .entry(session_id)
                            .or_default()
                            .push(UserDevice {
                                ip: None,
                                mac: Some(mac),
                                active_key: false,
                            });
                    }
                }

                // Include safe device metadata from registered customer keys.
                // Never return key hashes or public keys to the Admin UI.
                if let Ok(customer_keys) =
                    read_txn.open_table(crate::utils::customer_identity::CUSTOMER_DEVICE_KEYS_TABLE)
                {
                    if let Ok(iter) = customer_keys.iter() {
                        for item in iter {
                            let Ok((_key_hash, value)) = item else {
                                continue;
                            };
                            let Ok(key) =
                                serde_json::from_str::<CustomerDeviceKeyRecord>(value.value())
                            else {
                                continue;
                            };
                            if key.revoked_at.is_none() {
                                *active_keys_by_session
                                    .entry(key.session_id.clone())
                                    .or_default() += 1;
                            }
                            let device = UserDevice {
                                ip: key.last_ip.filter(|value| !value.is_empty()),
                                mac: key.last_mac.filter(|value| !value.is_empty()),
                                active_key: key.revoked_at.is_none(),
                            };
                            let entries = devices_by_session.entry(key.session_id).or_default();
                            if let Some(existing) = entries.iter_mut().find(|existing| {
                                existing.ip == device.ip && existing.mac == device.mac
                            }) {
                                existing.active_key |= device.active_key;
                            } else {
                                entries.push(device);
                            }
                        }
                    }
                }

                // Show every redeemed retail voucher associated with a session.
                // Coin-generated recovery vouchers have zero price/time and are
                // intentionally excluded from this customer-purchase column.
                let mut vouchers_by_session: std::collections::HashMap<String, Vec<(u64, String)>> =
                    std::collections::HashMap::new();
                if let Ok(vouchers) = read_txn.open_table(VOUCHERS_TABLE) {
                    if let Ok(iter) = vouchers.iter() {
                        for item in iter {
                            let Ok((code, value)) = item else { continue };
                            let Ok(voucher) = serde_json::from_str::<Voucher>(value.value()) else {
                                continue;
                            };

                            if !voucher.used || voucher.price <= 0.0 || voucher.time == 0 {
                                continue;
                            }

                            let Some(session_id) = voucher.session_id else {
                                continue;
                            };
                            let redeemed_at =
                                voucher.redeemed_at.or(voucher.created_at).unwrap_or(0);
                            vouchers_by_session
                                .entry(session_id)
                                .or_default()
                                .push((redeemed_at, code.value().to_string()));
                        }
                    }
                }

                if let Ok(iter) = sessions.iter() {
                    for item in iter {
                        let Ok((session_id, value)) = item else {
                            continue;
                        };
                        let Ok(session) =
                            serde_json::from_str::<crate::utils::db::Session>(value.value())
                        else {
                            continue;
                        };

                        let remaining_seconds = session.remaining_at(now);

                        // The Users page lists sessions that still have time,
                        // whether or not a device/MAC mapping exists.
                        if remaining_seconds == 0 {
                            continue;
                        }

                        let session_id = session_id.value().to_string();
                        let mut devices =
                            devices_by_session.remove(&session_id).unwrap_or_default();
                        devices.sort_by(|a, b| a.ip.cmp(&b.ip).then_with(|| a.mac.cmp(&b.mac)));
                        let active_device_keys =
                            active_keys_by_session.remove(&session_id).unwrap_or(0);
                        let mac = devices
                            .iter()
                            .find_map(|device| device.mac.clone())
                            .or_else(|| mac_by_session.get(&session_id).cloned())
                            .unwrap_or_else(|| "-".to_string());
                        let mut voucher_codes =
                            vouchers_by_session.remove(&session_id).unwrap_or_default();
                        voucher_codes.sort_by_key(|(redeemed_at, _)| *redeemed_at);

                        all_users.push(UserWithMac {
                            mac,
                            session_id: session_id.clone(),
                            name: session.name,
                            ip: session.ip,
                            paused: session.paused,
                            pause_attempts: session.pause_attempts,
                            pause_day: session.pause_day,
                            remaining_seconds,
                            voucher_codes: voucher_codes
                                .into_iter()
                                .map(|(_, code)| code)
                                .collect(),
                            devices,
                            active_device_keys,
                        });
                    }
                }
            }
        }

        all_users.sort_by(|a, b| a.mac.cmp(&b.mac));
        let total_users = all_users.len();
        let total_pages = if total_users == 0 {
            1
        } else {
            (total_users + limit - 1) / limit
        };
        let start = (page - 1) * limit;
        let end = (start + limit).min(total_users);
        let users = if start < total_users {
            all_users[start..end].to_vec()
        } else {
            Vec::new()
        };

        let response = UsersListResponse {
            ok: true,
            users,
            total_pages,
            current_page: page,
        };
        res.status = 200;
        res.body = serde_json::to_vec(&response).unwrap();
        res.content_type = String::from("application/json");
    });
}
