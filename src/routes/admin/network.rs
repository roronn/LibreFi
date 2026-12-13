use crate::network::server::Server;
use crate::utils::db::{CONFIG_TABLE, get_db};
use crate::utils::network_config::{NetworkApplyStatus, load_network_apply_status, save_network_apply_status};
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
}

fn default_lan_netmask() -> String {
    "255.255.255.0".to_string()
}

fn default_upstream_dns() -> Vec<String> {
    vec!["1.1.1.1".to_string(), "8.8.8.8".to_string()]
}

pub fn handle_network(server: &mut Server) {
    server.get("/api/admin/network/vlan-status", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }
        res.status = 200;
        res.body = serde_json::to_vec(&crate::utils::core_vlan::network_status())
            .unwrap_or_else(|_| b"{}".to_vec());
        res.content_type = "application/json".to_string();
    });

    server.get("/api/admin/credit-validity-settings", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }
        let enabled = crate::utils::db::credit_validity_enabled();
        let multiplier_tenths = crate::utils::db::credit_validity_multiplier_tenths();
        res.status = 200;
        res.body = serde_json::to_vec(
            &json!({"enabled": enabled, "multiplier_tenths": multiplier_tenths}),
        )
        .unwrap();
        res.content_type = "application/json".to_string();
    });
    server.post("/api/admin/credit-validity-settings", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }
        let value: serde_json::Value = match serde_json::from_slice(&req.body) {
            Ok(value) => value,
            Err(_) => {
                res.status = 400;
                res.body = b"{\"error\":\"Invalid credit validity settings\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };
        let Some(enabled) = value.get("enabled").and_then(|value| value.as_bool()) else {
            res.status = 400;
            res.body = b"{\"error\":\"Enabled must be true or false\"}".to_vec();
            res.content_type = "application/json".to_string();
            return;
        };
        let Some(multiplier_tenths) = value
            .get("multiplier_tenths")
            .and_then(|value| value.as_u64())
        else {
            res.status = 400;
            res.body = b"{\"error\":\"Multiplier must be provided in tenths\"}".to_vec();
            res.content_type = "application/json".to_string();
            return;
        };
        if multiplier_tenths < 15 {
            res.status = 400;
            res.body =
                b"{\"error\":\"Credit validity multiplier cannot be lower than 1.5x\"}".to_vec();
            res.content_type = "application/json".to_string();
            return;
        }
        if let Err(error) =
            crate::utils::db::set_credit_validity_multiplier_tenths(multiplier_tenths)
        {
            res.status = 500;
            res.body = serde_json::to_vec(&json!({"error": error})).unwrap_or_else(|_| {
                b"{\"error\":\"Unable to save credit validity multiplier\"}".to_vec()
            });
            res.content_type = "application/json".to_string();
            return;
        }
        if let Err(error) = crate::utils::db::set_credit_validity_enabled(enabled) {
            res.status = 500;
            res.body = serde_json::to_vec(&json!({"error": error})).unwrap_or_else(|_| {
                b"{\"error\":\"Unable to save credit validity settings\"}".to_vec()
            });
            res.content_type = "application/json".to_string();
            return;
        }
        res.status = 200;
        res.body = b"{\"ok\":true}".to_vec();
        res.content_type = "application/json".to_string();
    });
    server.get("/api/admin/session-settings", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }
        let mut seconds = 420u64;
        if let Ok(txn) = get_db().begin_read() {
            if let Ok(table) = txn.open_table(CONFIG_TABLE) {
                if let Ok(Some(value)) = table.get("wifi_grace_seconds") {
                    seconds = value.value().parse::<u64>().unwrap_or(420).clamp(420, 3600);
                }
            }
        }
        let detection = crate::utils::wifi_monitor::configured_settings();
        res.status = 200;
        res.body = serde_json::to_vec(&json!({
            "wifi_grace_seconds": seconds,
            "wifi_detection_interval_seconds": detection.interval_seconds,
            "wifi_detection_timeout_seconds": detection.inactivity_timeout_seconds
        })).unwrap();
        res.content_type = "application/json".to_string();
    });
    server.post("/api/admin/session-settings", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }
        let value: serde_json::Value = match serde_json::from_slice(&req.body) {
            Ok(v) => v,
            Err(_) => {
                res.status = 400;
                res.body = b"{\"error\":\"Invalid session settings\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };
        let Some(seconds) = value.get("wifi_grace_seconds").and_then(|v| v.as_u64()) else {
            res.status = 400;
            res.body = b"{\"error\":\"Disconnect grace period must be a whole number of seconds\"}"
                .to_vec();
            res.content_type = "application/json".to_string();
            return;
        };
        if !(420..=3600).contains(&seconds) {
            res.status = 400;
            res.body =
                b"{\"error\":\"Disconnect grace period must be between 420 and 3600 seconds\"}"
                    .to_vec();
            res.content_type = "application/json".to_string();
            return;
        }
        let current_detection = crate::utils::wifi_monitor::configured_settings();
        let interval_seconds = value
            .get("wifi_detection_interval_seconds")
            .and_then(|value| value.as_u64())
            .unwrap_or(current_detection.interval_seconds);
        let timeout_seconds = value
            .get("wifi_detection_timeout_seconds")
            .and_then(|value| value.as_u64())
            .unwrap_or(current_detection.inactivity_timeout_seconds);
        if let Err(error) = crate::utils::wifi_monitor::validate_settings(
            interval_seconds,
            timeout_seconds,
        ) {
            res.status = 400;
            res.body = serde_json::to_vec(&json!({"error": error})).unwrap();
            res.content_type = "application/json".to_string();
            return;
        }
        let txn = match get_db().begin_write() {
            Ok(t) => t,
            Err(_) => {
                res.status = 500;
                res.body = b"{\"error\":\"Unable to save session settings\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };
        {
            let mut table = match txn.open_table(CONFIG_TABLE) {
                Ok(t) => t,
                Err(_) => {
                    res.status = 500;
                    res.body = b"{\"error\":\"Unable to save session settings\"}".to_vec();
                    res.content_type = "application/json".to_string();
                    return;
                }
            };
            if table
                .insert("wifi_grace_seconds", seconds.to_string().as_str())
                .is_err()
                || table
                    .insert(
                        "wifi_detection_interval_seconds",
                        interval_seconds.to_string().as_str(),
                    )
                    .is_err()
                || table
                    .insert(
                        "wifi_detection_timeout_seconds",
                        timeout_seconds.to_string().as_str(),
                    )
                    .is_err()
            {
                res.status = 500;
                res.body = b"{\"error\":\"Unable to save session settings\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        }
        if txn.commit().is_err() {
            res.status = 500;
            res.body = b"{\"error\":\"Unable to save session settings\"}".to_vec();
            res.content_type = "application/json".to_string();
            return;
        }
        res.status = 200;
        res.body = b"{\"ok\":true}".to_vec();
        res.content_type = "application/json".to_string();
    });
    server.get("/api/admin/network", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }
        let mut status = crate::utils::core_vlan::installation_network_status();
        status["apply_status"] =
            serde_json::to_value(load_network_apply_status()).unwrap_or(serde_json::Value::Null);
        res.status = 200;
        res.body = serde_json::to_vec(&status).unwrap_or_else(|_| b"{}".to_vec());
        res.content_type = "application/json".to_string();
    });

    server.post("/api/admin/network/refresh", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        #[cfg(windows)]
        let result: Result<serde_json::Value, String> =
            Err("Live OpenWrt network detection is available only on OpenWrt.".to_string());

        #[cfg(not(windows))]
        let result: Result<serde_json::Value, String> = (|| {
            let config = crate::utils::core_vlan::installation_network_config()?;
            crate::utils::setup_captive_portal::setup_captive_portal(
                &config.lan_iface,
                &config.portal_ip,
                config.portal_dns_port,
            )?;
            crate::utils::network_config::set_active_network_config(config);
            crate::utils::setup_captive_portal::authorize_active_users();

            let status = NetworkApplyStatus {
                status: "applied".to_string(),
                message: "OpenWrt values detected. LibreFi captive-portal runtime rules were synchronized. OpenWrt configuration was read only and not changed.".to_string(),
                updated_at: crate::utils::db::current_timestamp() as u64,
            };
            save_network_apply_status(&status)?;
            Ok(crate::utils::core_vlan::installation_network_status())
        })();

        match result {
            Ok(mut status) => {
                status["apply_status"] =
                    serde_json::to_value(load_network_apply_status()).unwrap_or(serde_json::Value::Null);
                res.status = 200;
                res.body = serde_json::to_vec(&status).unwrap_or_else(|_| b"{}".to_vec());
            }
            Err(error) => {
                let status = NetworkApplyStatus {
                    status: "failed".to_string(),
                    message: error.clone(),
                    updated_at: crate::utils::db::current_timestamp() as u64,
                };
                let _ = save_network_apply_status(&status);
                res.status = 400;
                res.body = serde_json::to_vec(&json!({"error": error, "apply_status": status}))
                    .unwrap_or_else(|_| b"{\"error\":\"Network refresh failed\"}".to_vec());
            }
        }
        res.content_type = "application/json".to_string();
    });
}
