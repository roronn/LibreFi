use crate::network::server::{Request, Response, Server};
use crate::utils::db::{ACCESS_POINTS_TABLE, current_timestamp, generate_secure_id, get_db};
use crate::utils::network_config::{active_network_config, load_network_config};
use redb::{ReadableDatabase, ReadableTable};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddrV4, TcpStream},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use super::auth::parse_admin_payload;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccessPoint {
    ap_id: String,
    name: String,
    ip: String,
    location: String,
    created_at: u64,
}

#[derive(Deserialize)]
struct CreateAccessPointPayload {
    name: String,
    ip: String,
    #[serde(default)]
    location: String,
}

#[derive(Deserialize)]
struct UpdateAccessPointPayload {
    ap_id: String,
    name: String,
    ip: String,
    #[serde(default)]
    location: String,
}

#[derive(Deserialize)]
struct AccessPointIdPayload {
    ap_id: String,
}

#[derive(Debug, Serialize)]
struct DiscoveredAccessPoint {
    ip: String,
    mac: Option<String>,
    online: bool,
    web_management_ports: Vec<u16>,
    ssh_available: bool,
}

fn parse_mac_address(value: &str) -> Option<String> {
    let parts: Vec<&str> = value
        .split(|character| character == ':' || character == '-')
        .collect();
    if parts.len() != 6
        || parts
            .iter()
            .any(|part| part.len() != 2 || !part.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return None;
    }
    Some(
        parts
            .iter()
            .map(|part| part.to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join(":"),
    )
}

fn read_arp_neighbors() -> HashMap<Ipv4Addr, String> {
    #[cfg(target_os = "linux")]
    let output = std::fs::read_to_string("/proc/net/arp").unwrap_or_default();

    #[cfg(target_os = "windows")]
    let output = Command::new("arp")
        .arg("-a")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .map(|result| String::from_utf8_lossy(&result.stdout).into_owned())
        .unwrap_or_default();

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    let output = String::new();

    let mut neighbors = HashMap::new();
    for line in output.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some(ip) = fields
            .iter()
            .find_map(|field| field.parse::<Ipv4Addr>().ok())
        else {
            continue;
        };
        let Some(mac) = fields.iter().find_map(|field| parse_mac_address(field)) else {
            continue;
        };
        neighbors.insert(ip, mac);
    }
    neighbors
}

fn ping_host(ip: Ipv4Addr) -> bool {
    let mut command = Command::new("ping");
    #[cfg(target_os = "windows")]
    command
        .arg("-n")
        .arg("1")
        .arg("-w")
        .arg("400")
        .arg(ip.to_string());
    #[cfg(not(target_os = "windows"))]
    command
        .arg("-c")
        .arg("1")
        .arg("-W")
        .arg("1")
        .arg(ip.to_string());

    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn tcp_port_open(ip: Ipv4Addr, port: u16) -> bool {
    let address = SocketAddrV4::new(ip, port);
    TcpStream::connect_timeout(
        &std::net::SocketAddr::V4(address),
        Duration::from_millis(120),
    )
    .is_ok()
}

fn scan_lan_access_points() -> Result<Vec<DiscoveredAccessPoint>, String> {
    let config = active_network_config();
    let gateway: Ipv4Addr = config
        .portal_ip
        .parse()
        .map_err(|_| "Configured LibreFi LAN gateway address is invalid".to_string())?;
    let mask: Ipv4Addr = config
        .lan_netmask
        .parse()
        .map_err(|_| "Configured LibreFi LAN subnet mask is invalid".to_string())?;
    let mask_bits = u32::from(mask);
    let inverted_mask = !mask_bits;
    if mask_bits == 0 || (inverted_mask & inverted_mask.wrapping_add(1)) != 0 {
        return Err("Configured LibreFi LAN subnet mask is not contiguous".to_string());
    }

    let network = u32::from(gateway) & mask_bits;
    let broadcast = network | inverted_mask;
    let host_count = broadcast.saturating_sub(network).saturating_sub(1);
    if host_count > 512 {
        return Err(
            "LAN scan is limited to 512 host addresses. Use a smaller LAN subnet before scanning."
                .to_string(),
        );
    }

    let hosts: Vec<Ipv4Addr> = ((network + 1)..broadcast)
        .filter_map(|bits| {
            let ip = Ipv4Addr::from(bits);
            (ip != gateway).then_some(ip)
        })
        .collect();
    if hosts.is_empty() {
        return Ok(Vec::new());
    }

    let hosts = Arc::new(hosts);
    let next = Arc::new(AtomicUsize::new(0));
    let online = Arc::new(Mutex::new(Vec::<Ipv4Addr>::new()));
    let worker_count = hosts.len().min(16);
    let mut workers = Vec::with_capacity(worker_count);

    for _ in 0..worker_count {
        let hosts = Arc::clone(&hosts);
        let next = Arc::clone(&next);
        let online = Arc::clone(&online);
        workers.push(thread::spawn(move || {
            loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(ip) = hosts.get(index).copied() else {
                    break;
                };
                let ping_responded = ping_host(ip);
                let management_port_responded = [80, 443, 8080, 8443, 22]
                    .into_iter()
                    .any(|port| tcp_port_open(ip, port));
                if ping_responded || management_port_responded {
                    if let Ok(mut found) = online.lock() {
                        found.push(ip);
                    }
                }
            }
        }));
    }
    for worker in workers {
        let _ = worker.join();
    }

    let mut online_hosts = online
        .lock()
        .map_err(|_| "LAN scan result lock was poisoned".to_string())?
        .clone();
    online_hosts.sort_unstable();

    // A successful ping is only reachability evidence. These TCP checks merely
    // identify exposed management-service candidates; they do not prove that
    // LibreFi can authenticate to or configure the device.
    let arp = read_arp_neighbors();
    let mut discovered = Vec::with_capacity(online_hosts.len());
    for ip in online_hosts {
        let web_management_ports = [80, 443, 8080, 8443]
            .into_iter()
            .filter(|port| tcp_port_open(ip, *port))
            .collect();
        let ssh_available = tcp_port_open(ip, 22);
        discovered.push(DiscoveredAccessPoint {
            ip: ip.to_string(),
            mac: arp.get(&ip).cloned(),
            online: true,
            web_management_ports,
            ssh_available,
        });
    }

    Ok(discovered)
}

#[cfg(test)]
mod access_point_discovery_tests {
    use super::*;

    #[test]
    fn mac_addresses_are_normalized_and_validated() {
        assert_eq!(
            parse_mac_address("AA-BB-CC-DD-EE-FF"),
            Some("aa:bb:cc:dd:ee:ff".to_string())
        );
        assert_eq!(
            parse_mac_address("aa:bb:cc:dd:ee:ff"),
            Some("aa:bb:cc:dd:ee:ff".to_string())
        );
        assert_eq!(parse_mac_address("not-a-mac"), None);
        assert_eq!(parse_mac_address("aa:bb:cc:dd:ee"), None);
    }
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


    server.post("/api/admin/access-points/check", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        let access_points = match list_records() {
            Ok(records) => records,
            Err(error) => {
                json_response(res, 500, serde_json::json!({"ok": false, "error": error}));
                return;
            }
        };

        let statuses: Vec<serde_json::Value> = access_points
            .iter()
            .map(|access_point| {
                let online = access_point.ip.parse::<Ipv4Addr>().is_ok_and(|ip| {
                    ping_host(ip)
                        || [80, 443, 8080, 8443, 22]
                            .into_iter()
                            .any(|port| tcp_port_open(ip, port))
                });
                serde_json::json!({
                    "ap_id": access_point.ap_id,
                    "online": online
                })
            })
            .collect();

        json_response(
            res,
            200,
            serde_json::json!({
                "ok": true,
                "checked_at": current_timestamp(),
                "statuses": statuses
            }),
        );
    });

    server.post("/api/admin/access-points/scan", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        match scan_lan_access_points() {
            Ok(devices) => json_response(
                res,
                200,
                serde_json::json!({
                    "ok": true,
                    "devices": devices,
                    "note": "Reachability and open ports are detection hints only. Device model, manufacturer, authentication support, Wi-Fi bands, channels, and remote configuration capability are not confirmed."
                }),
            ),
            Err(error) => json_response(
                res,
                400,
                serde_json::json!({"ok": false, "error": error}),
            ),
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
