use crate::network::server::Server;
use crate::utils::multi_wan::{load_multi_wan_config, normalized_shares, save_multi_wan_config, MultiWanConfig};
use serde_json::json;
use super::auth::parse_admin_payload;

pub fn handle_multi_wan(server: &mut Server) {
    server.post("/api/admin/multi-wan/apply", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        match crate::utils::mwan3_runtime::apply_saved_config() {
            Ok(status) => {
                res.status = 200;
                res.body = serde_json::to_vec(&json!({
                    "ok": true,
                    "apply": "applied",
                    "runtime": status
                })).unwrap_or_else(|_| b"{\\"ok\\":true}".to_vec());
            }
            Err(error) => {
                res.status = 500;
                res.body = serde_json::to_vec(&json!({
                    "ok": false,
                    "apply": "failed",
                    "error": error
                })).unwrap_or_else(|_| b"{\\"ok\\":false}".to_vec());
            }
        }
        res.content_type = "application/json".to_string();
    });

    server.get("/api/admin/multi-wan/status", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        let status = crate::utils::mwan3_runtime::runtime_status();
        res.status = 200;
        res.body = serde_json::to_vec(&status).unwrap_or_else(|_| b"{}".to_vec());
        res.content_type = "application/json".to_string();
    });
    server.get("/api/admin/multi-wan", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        let config = load_multi_wan_config();
        let shares = normalized_shares(&config).unwrap_or_default();
        res.status = 200;
        res.body = serde_json::to_vec(&json!({
            "config": config,
            "normalized_shares": shares.into_iter().map(|(id, percent)| json!({
                "id": id,
                "percent": percent
            })).collect::<Vec<_>>()
        })).unwrap_or_else(|_| b"{}".to_vec());
        res.content_type = "application/json".to_string();
    });

    server.post("/api/admin/multi-wan", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        let config: MultiWanConfig = match serde_json::from_slice(&req.body) {
            Ok(value) => value,
            Err(_) => {
                res.status = 400;
                res.body = b"{\"error\":\"Invalid multi-ISP configuration payload\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };

        if let Err(error) = save_multi_wan_config(&config) {
            res.status = 400;
            res.body = serde_json::to_vec(&json!({"error": error}))
                .unwrap_or_else(|_| b"{\"error\":\"Invalid multi-ISP configuration\"}".to_vec());
            res.content_type = "application/json".to_string();
            return;
        }

        res.status = 200;
        res.body = b"{\"ok\":true,\"apply\":\"pending_routing_integration\"}".to_vec();
        res.content_type = "application/json".to_string();
    });
}
