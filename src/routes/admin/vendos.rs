use crate::network::server::Server;
use crate::utils::db::{
    VendoCoinSettings, delete_vendo, get_vendo_auth_verifier, get_vendo_coin_settings,
    get_vendo_coin_value_per_pulse, list_vendos, register_vendo, rename_vendo,
    revoke_vendo_credential, rotate_vendo_credential, set_vendo_coin_settings,
    set_vendo_coin_value_per_pulse, set_vendo_enabled, set_vendo_network_identity,
    get_vendo_ip_range, set_vendo_ip_range, suggest_vendo_static_ip, VendoIpRange,
};
use serde::{Deserialize, Serialize};

use super::auth::parse_admin_payload;

#[derive(Deserialize)]
struct CreateVendoPayload {
    name: String,
}

#[derive(Deserialize)]
struct VendoIdPayload {
    vendo_id: String,
}

#[derive(Deserialize)]
struct SetVendoEnabledPayload {
    vendo_id: String,
    enabled: bool,
}

#[derive(Deserialize)]
struct SetCoinValuePayload {
    vendo_id: String,
    coin_value_per_pulse: u32,
}

#[derive(Deserialize)]
struct SetCoinSettingsPayload {
    vendo_id: String,
    coin_value_per_pulse: u32,
    pulse_debounce_ms: u32,
    pulse_batch_delay_ms: u32,
}

#[derive(Deserialize)]
struct RenameVendoPayload {
    vendo_id: String,
    name: String,
}

#[derive(Deserialize)]
struct SetVendoNetworkIdentityPayload {
    vendo_id: String,
    physical_mac: Option<String>,
    static_ip: Option<String>,
}

#[derive(Deserialize)]
struct SetVendoIpRangePayload {
    start_ip: String,
    end_ip: String,
}

#[derive(Serialize)]
struct AdminVendo {
    vendo_id: String,
    name: String,
    enabled: bool,
    online: bool,
    credential_active: bool,
    coin_value_per_pulse: u32,
    pulse_debounce_ms: u32,
    pulse_batch_delay_ms: u32,
    physical_mac: Option<String>,
    static_ip: Option<String>,
    created_at: u64,
}

fn parse_payload<T: for<'de> Deserialize<'de>>(
    req: &crate::network::server::Request,
    res: &mut crate::network::server::Response,
) -> Option<T> {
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
            res.status = 400;
            res.body = serde_json::json!({
                "ok": false,
                "error": format!("Invalid vendo payload: {error}")
            })
            .to_string()
            .into_bytes();
            res.content_type = "application/json".to_string();
            None
        }
    }
}

fn json_response(
    res: &mut crate::network::server::Response,
    status: u16,
    value: serde_json::Value,
) {
    res.status = status;
    res.body = value.to_string().into_bytes();
    res.content_type = "application/json".to_string();
}

pub fn handle_vendos(server: &mut Server) {
    server.get("/api/admin/vendos/network-status", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }
        let mut status = crate::utils::vendo_network::network_status();
        if let Some(object) = status.as_object_mut() {
            object.insert("ok".to_string(), serde_json::json!(true));
        }
        json_response(res, 200, status);
    });

    server.put("/api/admin/vendos/network-config", |req, res| {
        #[derive(Deserialize)]
        struct Payload { parent_iface: String }
        let Some(payload) = parse_payload::<Payload>(req, res) else { return; };
        let config = crate::utils::vendo_network::VendoNetworkConfig {
            parent_iface: payload.parent_iface,
        };
        match crate::utils::vendo_network::save_config(&config) {
            Ok(()) => json_response(res, 200, serde_json::json!({
                "ok": true,
                "message": "Vendo VLAN parent interface saved. Network settings have not been applied."
            })),
            Err(error) => json_response(res, 400, serde_json::json!({"ok": false, "error": error})),
        }
    });

    server.post("/api/admin/vendos/apply-network", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }
        match crate::utils::vendo_network::apply_vendo_vlan() {
            Ok(()) => json_response(res, 200, serde_json::json!({
                "ok": true,
                "message": "VLAN 40, its isolated firewall zone, and Vendo DHCP scope were applied."
            })),
            Err(error) => json_response(res, 400, serde_json::json!({"ok": false, "error": error})),
        }
    });


    // List vendos. Raw credentials and stored credential hashes are never returned.
    server.get("/api/admin/vendos", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        let vendos = match list_vendos() {
            Ok(vendos) => vendos,
            Err(error) => {
                json_response(res, 500, serde_json::json!({"ok": false, "error": error}));
                return;
            }
        };

        let online_ids = crate::routes::ws::state::list_online_vendo_ids();
        let mut output = Vec::with_capacity(vendos.len());

        for vendo in vendos {
            let credential_active = match get_vendo_auth_verifier(&vendo.vendo_id) {
                Ok(verifier) => verifier.is_some(),
                Err(error) => {
                    json_response(res, 500, serde_json::json!({"ok": false, "error": error}));
                    return;
                }
            };

            let coin_settings = match get_vendo_coin_settings(&vendo.vendo_id) {
                Ok(settings) => settings,
                Err(error) => {
                    json_response(res, 500, serde_json::json!({"ok": false, "error": error}));
                    return;
                }
            };

            output.push(AdminVendo {
                online: online_ids.contains(&vendo.vendo_id),
                vendo_id: vendo.vendo_id,
                name: vendo.name,
                enabled: vendo.enabled,
                credential_active,
                coin_value_per_pulse: coin_settings.coin_value_per_pulse,
                pulse_debounce_ms: coin_settings.pulse_debounce_ms,
                pulse_batch_delay_ms: coin_settings.pulse_batch_delay_ms,
                physical_mac: vendo.physical_mac,
                static_ip: vendo.static_ip,
                created_at: vendo.created_at,
            });
        }

        let ip_range = match get_vendo_ip_range() {
            Ok(range) => range,
            Err(error) => {
                json_response(res, 500, serde_json::json!({"ok": false, "error": error}));
                return;
            }
        };
        let suggested_static_ip = match suggest_vendo_static_ip() {
            Ok(ip) => ip,
            Err(error) => {
                json_response(res, 500, serde_json::json!({"ok": false, "error": error}));
                return;
            }
        };
        json_response(res, 200, serde_json::json!({
            "ok": true,
            "vendos": output,
            "ip_range": ip_range,
            "suggested_static_ip": suggested_static_ip
        }));
    });

    // Permanently remove a vendo registration. Historical payment records are retained.
    server.delete("/api/admin/vendos", |req, res| {
        let Some(payload) = parse_payload::<VendoIdPayload>(req, res) else {
            return;
        };

        match crate::routes::ws::state::mutate_vendo_connection(&payload.vendo_id, || {
            delete_vendo(&payload.vendo_id)
        }) {
            Ok(()) => {
                json_response(
                    res,
                    200,
                    serde_json::json!({"ok": true, "vendo_id": payload.vendo_id}),
                );
            }
            Err(error) => {
                let status = if error == "Vendo not found" { 404 } else { 500 };
                json_response(
                    res,
                    status,
                    serde_json::json!({"ok": false, "error": error}),
                );
            }
        }
    });

    // Register a device. The raw credential is returned only in this response.
    server.post("/api/admin/vendos", |req, res| {
        let Some(payload) = parse_payload::<CreateVendoPayload>(req, res) else {
            return;
        };

        match register_vendo(&payload.name) {
            Ok((vendo, credential)) => {
                json_response(
                    res,
                    201,
                    serde_json::json!({
                        "ok": true,
                        "vendo": vendo,
                        "credential": credential,
                        "credential_notice": "Save this credential now. It will not be shown again."
                    }),
                );
            }
            Err(error) => {
                json_response(res, 400, serde_json::json!({"ok": false, "error": error}));
            }
        }
    });

    // Rename a registered vendo without changing its ID, credential, or connection.
    server.post("/api/admin/vendos/rename", |req, res| {
        let Some(payload) = parse_payload::<RenameVendoPayload>(req, res) else {
            return;
        };

        match rename_vendo(&payload.vendo_id, &payload.name) {
            Ok(vendo) => {
                json_response(res, 200, serde_json::json!({"ok": true, "vendo": vendo}));
            }
            Err(error) => {
                let status = if error == "Vendo not found" { 404 } else { 400 };
                json_response(
                    res,
                    status,
                    serde_json::json!({"ok": false, "error": error}),
                );
            }
        }
    });

    // Enable or disable one device. Online state is independent of enabled state.
    server.put("/api/admin/vendos", |req, res| {
        let Some(payload) = parse_payload::<SetVendoEnabledPayload>(req, res) else {
            return;
        };

        match set_vendo_enabled(&payload.vendo_id, payload.enabled) {
            Ok(vendo) => {
                json_response(res, 200, serde_json::json!({"ok": true, "vendo": vendo}));
            }
            Err(error) => {
                let status = if error == "Vendo not found" { 404 } else { 500 };
                json_response(
                    res,
                    status,
                    serde_json::json!({"ok": false, "error": error}),
                );
            }
        }
    });

    // Configure the whole-peso value represented by each pulse.
    // The setting is captured when the next customer reserves this vendo.
    server.put("/api/admin/vendos/coin-value", |req, res| {
        let Some(payload) = parse_payload::<SetCoinValuePayload>(req, res) else {
            return;
        };

        match set_vendo_coin_value_per_pulse(&payload.vendo_id, payload.coin_value_per_pulse) {
            Ok(value) => {
                json_response(
                    res,
                    200,
                    serde_json::json!({
                        "ok": true,
                        "vendo_id": payload.vendo_id,
                        "coin_value_per_pulse": value,
                        "applies": "next_reservation",
                    }),
                );
            }
            Err(error) => {
                let status = if error == "Vendo not found" { 404 } else { 400 };
                json_response(
                    res,
                    status,
                    serde_json::json!({"ok": false, "error": error}),
                );
            }
        }
    });

    // Update coin denomination and pulse timing for future reservations.
    server.put("/api/admin/vendos/coin-settings", |req, res| {
        let Some(payload) = parse_payload::<SetCoinSettingsPayload>(req, res) else {
            return;
        };

        let settings = VendoCoinSettings {
            coin_value_per_pulse: payload.coin_value_per_pulse,
            pulse_debounce_ms: payload.pulse_debounce_ms,
            pulse_batch_delay_ms: payload.pulse_batch_delay_ms,
        };
        match set_vendo_coin_settings(&payload.vendo_id, settings) {
            Ok(saved) => {
                json_response(
                    res,
                    200,
                    serde_json::json!({
                        "ok": true,
                        "vendo_id": payload.vendo_id,
                        "coin_value_per_pulse": saved.coin_value_per_pulse,
                        "pulse_debounce_ms": saved.pulse_debounce_ms,
                        "pulse_batch_delay_ms": saved.pulse_batch_delay_ms,
                        "applies": "next_reservation",
                    }),
                );
            }
            Err(error) => {
                let status = if error == "Vendo not found" { 404 } else { 400 };
                json_response(
                    res,
                    status,
                    serde_json::json!({"ok": false, "error": error}),
                );
            }
        }
    });

    // Save the Vendo DHCP suggestion range. This never applies network changes.
    server.put("/api/admin/vendos/ip-range", |req, res| {
        let Some(payload) = parse_payload::<SetVendoIpRangePayload>(req, res) else {
            return;
        };
        match set_vendo_ip_range(VendoIpRange {
            start_ip: payload.start_ip,
            end_ip: payload.end_ip,
        }) {
            Ok(range) => {
                let suggested = match suggest_vendo_static_ip() {
                    Ok(ip) => ip,
                    Err(error) => {
                        json_response(res, 500, serde_json::json!({"ok": false, "error": error}));
                        return;
                    }
                };
                json_response(res, 200, serde_json::json!({
                    "ok": true,
                    "ip_range": range,
                    "suggested_static_ip": suggested,
                    "apply": "not_applied"
                }));
            }
            Err(error) => json_response(res, 400, serde_json::json!({"ok": false, "error": error})),
        }
    });

    // Explicitly apply saved physical Vendo MAC/IP assignments to OpenWrt dnsmasq.
    server.post("/api/admin/vendos/apply-dhcp", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }
        match crate::utils::vendo_dhcp::apply_vendo_dhcp_reservations() {
            Ok(applied) => json_response(res, 200, serde_json::json!({
                "ok": true,
                "applied": applied,
                "message": format!("Applied {applied} Vendo DHCP reservation(s).")
            })),
            Err(error) => json_response(res, 400, serde_json::json!({
                "ok": false,
                "error": error
            })),
        }
    });

    // Assign a physical controller MAC and static IP. This does not apply DHCP changes.
    server.put("/api/admin/vendos/network-identity", |req, res| {
        let Some(payload) = parse_payload::<SetVendoNetworkIdentityPayload>(req, res) else {
            return;
        };

        match set_vendo_network_identity(
            &payload.vendo_id,
            payload.physical_mac.as_deref(),
            payload.static_ip.as_deref(),
        ) {
            Ok(vendo) => {
                json_response(
                    res,
                    200,
                    serde_json::json!({
                        "ok": true,
                        "vendo_id": vendo.vendo_id,
                        "physical_mac": vendo.physical_mac,
                        "static_ip": vendo.static_ip,
                        "apply": "not_applied",
                    }),
                );
            }
            Err(error) => {
                let status = if error == "Vendo not found" { 404 } else { 400 };
                json_response(res, status, serde_json::json!({"ok": false, "error": error}));
            }
        }
    });

    // Rotate the credential and invalidate the old authenticated socket.
    server.post("/api/admin/vendos/rotate", |req, res| {
        let Some(payload) = parse_payload::<VendoIdPayload>(req, res) else {
            return;
        };

        match crate::routes::ws::state::mutate_vendo_connection(&payload.vendo_id, || {
            rotate_vendo_credential(&payload.vendo_id)
        }) {
            Ok(credential) => {
                json_response(
                    res,
                    200,
                    serde_json::json!({
                        "ok": true,
                        "vendo_id": payload.vendo_id,
                        "credential": credential,
                        "credential_notice": "Save this credential now. It will not be shown again."
                    }),
                );
            }
            Err(error) => {
                let status = if error == "Vendo credential not found" {
                    404
                } else {
                    500
                };
                json_response(
                    res,
                    status,
                    serde_json::json!({"ok": false, "error": error}),
                );
            }
        }
    });

    // Revoke the credential and invalidate the current authenticated socket.
    server.post("/api/admin/vendos/revoke", |req, res| {
        let Some(payload) = parse_payload::<VendoIdPayload>(req, res) else {
            return;
        };

        match crate::routes::ws::state::mutate_vendo_connection(&payload.vendo_id, || {
            revoke_vendo_credential(&payload.vendo_id)
        }) {
            Ok(()) => {
                json_response(
                    res,
                    200,
                    serde_json::json!({"ok": true, "vendo_id": payload.vendo_id, "revoked": true}),
                );
            }
            Err(error) => {
                let status = if error == "Vendo credential not found" {
                    404
                } else {
                    500
                };
                json_response(
                    res,
                    status,
                    serde_json::json!({"ok": false, "error": error}),
                );
            }
        }
    });
}
