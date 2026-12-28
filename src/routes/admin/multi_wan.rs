use super::auth::parse_admin_payload;
use crate::network::server::Server;
use crate::utils::multi_wan::{
    MultiWanConfig, load_multi_wan_config, normalized_shares, save_multi_wan_config,
};
use serde_json::json;

pub fn handle_multi_wan(server: &mut Server) {
    server.get("/api/admin/multi-wan/interfaces", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        match crate::utils::mwan3_runtime::detect_openwrt_network_interfaces() {
            Ok(interfaces) => {
                res.status = 200;
                res.body = serde_json::to_vec(&json!({
                    "available": true,
                    "interfaces": interfaces
                }))
                .unwrap_or_default();
            }
            Err(error) => {
                res.status = 503;
                res.body = serde_json::to_vec(&json!({
                    "available": false,
                    "error": error
                }))
                .unwrap_or_default();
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
        res.body = serde_json::to_vec(&status).unwrap_or_default();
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
        }))
        .unwrap_or_default();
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
            res.body = serde_json::to_vec(&json!({"error": error})).unwrap_or_default();
            res.content_type = "application/json".to_string();
            return;
        }

        res.status = 200;
        res.body = b"{\"ok\":true,\"apply\":\"saved_not_applied\"}".to_vec();
        res.content_type = "application/json".to_string();
    });
    server.post("/api/admin/multi-wan/apply", |req, res| {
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
                res.body = serde_json::to_vec(&json!({
                    "error": "Invalid multi-ISP configuration payload"
                }))
                .unwrap_or_default();
                res.content_type = "application/json".to_string();
                return;
            }
        };
        let previous_config = load_multi_wan_config();
        if let Err(error) = save_multi_wan_config(&config) {
            res.status = 400;
            res.body = serde_json::to_vec(&json!({ "error": error })).unwrap_or_default();
            res.content_type = "application/json".to_string();
            return;
        }

        match crate::utils::mwan3_apply::apply_multi_wan_config(&config) {
            Ok(result) => {
                res.status = 200;
                res.body = serde_json::to_vec(&result).unwrap_or_default();
            }
            Err(error) => {
                let rollback = save_multi_wan_config(&previous_config);
                let message = match rollback {
                    Ok(()) => format!(
                        "{error}. The previously saved Multi-WAN configuration was restored."
                    ),
                    Err(rollback_error) => format!(
                        "{error}. Failed to restore the previous saved configuration: {rollback_error}"
                    ),
                };
                res.status = 400;
                res.body = serde_json::to_vec(&json!({ "error": message })).unwrap_or_default();
            }
        }
        res.content_type = "application/json".to_string();
    });

    server.post("/api/admin/multi-wan/install", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        match crate::utils::mwan3_apply::install_mwan3_package() {
            Ok(message) => {
                res.status = 200;
                res.body = serde_json::to_vec(&json!({ "installed": true, "message": message }))
                    .unwrap_or_default();
            }
            Err(error) => {
                res.status = 400;
                res.body = serde_json::to_vec(&json!({ "error": error })).unwrap_or_default();
            }
        }
        res.content_type = "application/json".to_string();
    });
}
