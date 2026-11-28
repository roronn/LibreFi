use crate::network::server::Request;
use base64::Engine;
use serde_json::Value;

use super::LAN_SUBNET;

/// Admin APIs are intentionally available only from localhost or the private
/// LibreFi LAN. This is network access control, not password authentication.
fn is_allowed_admin_ip(ip: &str) -> bool {
    ip == "127.0.0.1" || ip == "::1" || ip.starts_with(LAN_SUBNET)
}

pub fn parse_admin_payload(req: &Request) -> Result<String, (u16, Vec<u8>)> {
    if !is_allowed_admin_ip(&req.ip) {
        return Err((
            403,
            b"{\"error\":\"Admin access is restricted to the local device and LibreFi LAN\"}".to_vec(),
        ));
    }

    let json = if req.body.is_empty() {
        let encoded = req
            .query
            .split('&')
            .find_map(|param| param.strip_prefix("payload="))
            .ok_or_else(|| {
                (
                    400,
                    b"{\"error\":\"Missing admin payload\"}".to_vec(),
                )
            })?;

        let encoded = encoded
            .replace("%2B", "+")
            .replace("%2F", "/")
            .replace("%3D", "=");

        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| {
                (
                    400,
                    b"{\"error\":\"Invalid admin query payload\"}".to_vec(),
                )
            })?;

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

    serde_json::from_str::<Value>(&json).map_err(|_| {
        (
            400,
            b"{\"error\":\"Invalid JSON admin payload\"}".to_vec(),
        )
    })?;

    Ok(json)
}
