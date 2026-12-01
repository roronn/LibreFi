use crate::network::server::Server;
use crate::utils::network_config::{load_network_config, save_network_config, NetworkConfig};
use serde::Deserialize;
use serde_json::json;

use super::auth::parse_admin_payload;

#[derive(Deserialize)]
struct NetworkPayload {
    lan_iface: String,
    portal_ip: String,
    portal_dns_port: u16,
    #[serde(default)]
    wan_iface: String,
}

pub fn handle_network(server: &mut Server) {
    server.get("/api/admin/network", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        res.status = 200;
        res.body = serde_json::to_vec(&load_network_config()).unwrap_or_else(|_| b"{}".to_vec());
        res.content_type = "application/json".to_string();
    });

    server.post("/api/admin/network", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        let payload: NetworkPayload = match serde_json::from_slice(&req.body) {
            Ok(value) => value,
            Err(_) => {
                res.status = 400;
                res.body = serde_json::to_vec(&json!({"error":"Invalid network configuration payload"})).unwrap();
                res.content_type = "application/json".to_string();
                return;
            }
        };

        let config = NetworkConfig {
            lan_iface: payload.lan_iface.trim().to_string(),
            portal_ip: payload.portal_ip.trim().to_string(),
            portal_dns_port: payload.portal_dns_port,
            wan_iface: payload.wan_iface.trim().to_string(),
        };

        if let Err(error) = save_network_config(&config) {
            res.status = 400;
            res.body = serde_json::to_vec(&json!({"error":error})).unwrap();
            res.content_type = "application/json".to_string();
            return;
        }

        res.status = 200;
        res.body = b"{\"ok\":true,\"apply\":\"next_reboot\"}".to_vec();
        res.content_type = "application/json".to_string();
    });
}
