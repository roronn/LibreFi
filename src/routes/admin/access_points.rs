use crate::network::server::{Request, Response, Server};
use crate::utils::db::{ACCESS_POINTS_TABLE, current_timestamp, generate_secure_id, get_db};
use crate::utils::network_config::load_network_config;
use redb::{ReadableDatabase, ReadableTable};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

use super::auth::parse_admin_payload;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccessPoint {
    ap_id: String,
    name: String,
    ip: String,
    location: String,
    enabled: bool,
    created_at: u64,
}

#[derive(Deserialize)]
struct CreateAccessPointPayload {
    name: String,
    ip: String,
    #[serde(default)]
    location: String,
    #[serde(default = "default_enabled")]
    enabled: bool,
}

#[derive(Deserialize)]
struct UpdateAccessPointPayload {
    ap_id: String,
    name: String,
    ip: String,
    #[serde(default)]
    location: String,
    enabled: bool,
}

#[derive(Deserialize)]
struct AccessPointIdPayload {
    ap_id: String,
}

fn default_enabled() -> bool {
    true
}

fn json_response(res: &mut Response, status: u16, value: serde_json::Value) {
    res.status = status;
    res.body = value.to_string().into_bytes();
    res.content_type = "application/json".to_string();
}

fn parse_payload<T: for<'de> Deserialize<'de>>(req: &Request, res: &mut Response) -> Option<T> {
    let json = match parse_admin_payload(req) {
        Ok(json) => json,
        Err((status, body)) => {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return None;
        }
    };

    match serde_json::from_str(&json) {
        Ok(payload) => Some(payload),
        Err(error) => {
            json_response(
                res,
                400,
                serde_json::json!({
                    "ok": false,
                    "error": format!("Invalid access point payload: {error}")
                }),
            );
            None
        }
    }
}

fn validate_access_point(name: &str, ip: &str, location: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(
            "Access point name must contain 1-64 characters and no control characters".to_string(),
        );
    }

    if location.chars().count() > 128 || location.chars().any(char::is_control) {
        return Err("Access point location must be 128 characters or fewer".to_string());
    }

    let address: Ipv4Addr = ip
        .trim()
        .parse()
        .map_err(|_| "Access point IP must be a valid IPv4 address".to_string())?;
    if address.is_unspecified()
        || address.is_loopback()
        || address.is_multicast()
        || address == Ipv4Addr::BROADCAST
    {
        return Err("Access point IP must be a usable IPv4 address".to_string());
    }

    let network_config = load_network_config();
    let gateway: Ipv4Addr = network_config
        .portal_ip
        .parse()
        .map_err(|_| "Configured LAN gateway address is invalid".to_string())?;
    let mask: Ipv4Addr = network_config
        .lan_netmask
        .parse()
        .map_err(|_| "Configured LAN subnet mask is invalid".to_string())?;
    let mask_bits = u32::from(mask);
    let address_bits = u32::from(address);
    let network_bits = u32::from(gateway) & mask_bits;
    let broadcast_bits = network_bits | !mask_bits;
    if (address_bits & mask_bits) != network_bits
        || address_bits == network_bits
        || address_bits == broadcast_bits
    {
        return Err(
            "Access point IP must be a usable address within the configured LibreFi LAN subnet"
                .to_string(),
        );
    }
    if address == gateway {
        return Err("Access point IP cannot be the LibreFi gateway address".to_string());
    }

    Ok(())
}

fn list_records() -> Result<Vec<AccessPoint>, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|error| error.to_string())?;
    let table = read_txn
        .open_table(ACCESS_POINTS_TABLE)
        .map_err(|error| error.to_string())?;
    let mut records = Vec::new();

    for entry in table.iter().map_err(|error| error.to_string())? {
        let (_, value) = entry.map_err(|error| error.to_string())?;
        records.push(serde_json::from_str(value.value()).map_err(|error| error.to_string())?);
    }

    records.sort_by(|left: &AccessPoint, right| {
        left.name.to_lowercase().cmp(&right.name.to_lowercase())
    });
    Ok(records)
}

pub fn handle_access_points(server: &mut Server) {
    server.get("/api/admin/access-points", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        match list_records() {
            Ok(access_points) => json_response(
                res,
                200,
                serde_json::json!({"ok": true, "access_points": access_points}),
            ),
            Err(error) => json_response(res, 500, serde_json::json!({"ok": false, "error": error})),
        }
    });

    server.post("/api/admin/access-points", |req, res| {
        let Some(payload) = parse_payload::<CreateAccessPointPayload>(req, res) else { return; };
        let name = payload.name.trim();
        let ip = payload.ip.trim();
        let location = payload.location.trim();
        if let Err(error) = validate_access_point(name, ip, location) {
            json_response(res, 400, serde_json::json!({"ok": false, "error": error}));
            return;
        }

        let db = get_db();
        let write_txn = match db.begin_write() {
            Ok(txn) => txn,
            Err(error) => {
                json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                return;
            }
        };
        let ap_id = match generate_secure_id() {
            Ok(id) => id,
            Err(error) => {
                json_response(res, 500, serde_json::json!({"ok": false, "error": error}));
                return;
            }
        };
        let record = AccessPoint {
            ap_id: ap_id.clone(),
            name: name.to_string(),
            ip: ip.to_string(),
            location: location.to_string(),
            enabled: payload.enabled,
            created_at: current_timestamp(),
        };
        let serialized = match serde_json::to_string(&record) {
            Ok(value) => value,
            Err(error) => {
                json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                return;
            }
        };

        {
            let mut table = match write_txn.open_table(ACCESS_POINTS_TABLE) {
                Ok(table) => table,
                Err(error) => {
                    json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                    return;
                }
            };
            let duplicate = match table.iter() {
                Ok(entries) => entries.filter_map(Result::ok).any(|(_, value)| {
                    serde_json::from_str::<AccessPoint>(value.value())
                        .map(|existing| existing.ip == ip)
                        .unwrap_or(false)
                }),
                Err(error) => {
                    json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                    return;
                }
            };
            if duplicate {
                json_response(res, 409, serde_json::json!({"ok": false, "error": "An access point with this IP address is already registered"}));
                return;
            }
            if let Err(error) = table.insert(ap_id.as_str(), serialized.as_str()) {
                json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                return;
            }
        }

        match write_txn.commit() {
            Ok(()) => json_response(res, 201, serde_json::json!({"ok": true, "access_point": record})),
            Err(error) => json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()})),
        }
    });

    server.put("/api/admin/access-points", |req, res| {
        let Some(payload) = parse_payload::<UpdateAccessPointPayload>(req, res) else { return; };
        let name = payload.name.trim();
        let ip = payload.ip.trim();
        let location = payload.location.trim();
        if let Err(error) = validate_access_point(name, ip, location) {
            json_response(res, 400, serde_json::json!({"ok": false, "error": error}));
            return;
        }

        let db = get_db();
        let write_txn = match db.begin_write() {
            Ok(txn) => txn,
            Err(error) => {
                json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                return;
            }
        };

        let mut record = {
            let table = match write_txn.open_table(ACCESS_POINTS_TABLE) {
                Ok(table) => table,
                Err(error) => {
                    json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                    return;
                }
            };
            match table.get(payload.ap_id.as_str()) {
                Ok(Some(value)) => match serde_json::from_str::<AccessPoint>(value.value()) {
                    Ok(record) => record,
                    Err(error) => {
                        json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                        return;
                    }
                },
                Ok(None) => {
                    json_response(res, 404, serde_json::json!({"ok": false, "error": "Access point not found"}));
                    return;
                }
                Err(error) => {
                    json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                    return;
                }
            }
        };

        {
            let table = match write_txn.open_table(ACCESS_POINTS_TABLE) {
                Ok(table) => table,
                Err(error) => {
                    json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                    return;
                }
            };
            let duplicate = match table.iter() {
                Ok(entries) => entries.filter_map(Result::ok).any(|(key, value)| {
                    key.value() != payload.ap_id
                        && serde_json::from_str::<AccessPoint>(value.value())
                            .map(|existing| existing.ip == ip)
                            .unwrap_or(false)
                }),
                Err(error) => {
                    json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                    return;
                }
            };
            if duplicate {
                json_response(res, 409, serde_json::json!({"ok": false, "error": "An access point with this IP address is already registered"}));
                return;
            }
        }

        record.name = name.to_string();
        record.ip = ip.to_string();
        record.location = location.to_string();
        record.enabled = payload.enabled;
        let serialized = match serde_json::to_string(&record) {
            Ok(value) => value,
            Err(error) => {
                json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                return;
            }
        };
        {
            let mut table = match write_txn.open_table(ACCESS_POINTS_TABLE) {
                Ok(table) => table,
                Err(error) => {
                    json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                    return;
                }
            };
            if let Err(error) = table.insert(payload.ap_id.as_str(), serialized.as_str()) {
                json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()}));
                return;
            }
        }

        match write_txn.commit() {
            Ok(()) => json_response(res, 200, serde_json::json!({"ok": true, "access_point": record})),
            Err(error) => json_response(res, 500, serde_json::json!({"ok": false, "error": error.to_string()})),
        }
    });

    server.delete("/api/admin/access-points", |req, res| {
        let Some(payload) = parse_payload::<AccessPointIdPayload>(req, res) else {
            return;
        };
        let db = get_db();
        let write_txn = match db.begin_write() {
            Ok(txn) => txn,
            Err(error) => {
                json_response(
                    res,
                    500,
                    serde_json::json!({"ok": false, "error": error.to_string()}),
                );
                return;
            }
        };

        let removed = {
            let mut table = match write_txn.open_table(ACCESS_POINTS_TABLE) {
                Ok(table) => table,
                Err(error) => {
                    json_response(
                        res,
                        500,
                        serde_json::json!({"ok": false, "error": error.to_string()}),
                    );
                    return;
                }
            };
            match table.remove(payload.ap_id.as_str()) {
                Ok(value) => value.is_some(),
                Err(error) => {
                    json_response(
                        res,
                        500,
                        serde_json::json!({"ok": false, "error": error.to_string()}),
                    );
                    return;
                }
            }
        };

        if !removed {
            json_response(
                res,
                404,
                serde_json::json!({"ok": false, "error": "Access point not found"}),
            );
            return;
        }

        match write_txn.commit() {
            Ok(()) => json_response(res, 200, serde_json::json!({"ok": true, "deleted": true})),
            Err(error) => json_response(
                res,
                500,
                serde_json::json!({"ok": false, "error": error.to_string()}),
            ),
        }
    });
}
