use crate::network::server::Server;
use crate::utils::network_config::{load_network_config, load_network_apply_status, save_network_config, NetworkConfig};
use serde::Deserialize;
use serde_json::json;

use super::auth::parse_admin_payload;

#[derive(Deserialize)]
struct NetworkPayload {
    lan_iface: String,
    portal_ip: String,
    #[serde(default = "default_lan_netmask")]
    lan_netmask: String,
    portal_dns_port: u16,
    #[serde(default = "default_upstream_dns")]
    upstream_dns: Vec<String>,
    #[serde(default)]
    wan_iface: String,
}

fn default_lan_netmask() -> String {
    "255.255.255.0".to_string()
}

fn default_upstream_dns() -> Vec<String> {
    vec!["1.1.1.1".to_string(), "8.8.8.8".to_string()]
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
        let mut response = serde_json::to_value(load_network_config()).unwrap_or_else(|_| json!({}));
        response["apply_status"] = serde_json::to_value(load_network_apply_status()).unwrap_or(serde_json::Value::Null);
        res.body = serde_json::to_vec(&response).unwrap_or_else(|_| b"{}".to_vec());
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
            lan_netmask: payload.lan_netmask.trim().to_string(),
            portal_dns_port: payload.portal_dns_port,
            upstream_dns: payload.upstream_dns.iter().map(|value| value.trim().to_string()).collect(),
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
