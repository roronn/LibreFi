use crate::network::server::Server;
use crate::utils::db::{
    Session, bind_device_to_session_if_unclaimed, create_session_without_device, current_timestamp,
    find_session_by_browser_token, find_session_by_mac, generate_browser_token,
    generate_secure_id, link_device_and_browser_to_session, settle_and_get_session,
};

fn json_error(status: u16, message: &str, res: &mut crate::network::server::Response) {
    res.status = status;
    res.body = serde_json::json!({ "error": message })
        .to_string()
        .into_bytes();
    res.content_type = "application/json".to_string();
}

pub fn init(server: &mut Server) {
    server.get("/api/init", |req, res| {
        let now = current_timestamp();

        let supplied_token = req
            .query
            .split('&')
            .filter_map(|part| {
                let (key, value) = part.split_once('=')?;
                if key == "browser_token" {
                    Some(value)
                } else {
                    None
                }
            })
            .next()
            .filter(|token| token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()));

        // A valid browser token restores its session. When the server can
        // observe a previously registered LAN MAC, that device association
        // also lets another browser on the same physical device join the
        // existing session. A matching MAC wins only when it is already
        // linked; an unlinked/new MAC never claims another session.
        let mac = crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip);

        let token_session_id = if let Some(token) = supplied_token {
            match find_session_by_browser_token(token) {
                Ok(id) => id,
                Err(_) => {
                    json_error(500, "Could not look up browser session", res);
                    return;
                }
            }
        } else {
            None
        };

        let device_session_id = if let Some(device_mac) = mac.as_deref() {
            match find_session_by_mac(device_mac) {
                Ok(id) => id,
                Err(_) => {
                    json_error(500, "Could not look up registered device session", res);
                    return;
                }
            }
        } else {
            None
        };

        let (existing_session_id, existing_browser_token) =
            match (token_session_id, device_session_id) {
                (Some(token_session), Some(device_session))
                    if token_session == device_session =>
                {
                    (Some(device_session), supplied_token.map(str::to_string))
                }
                (_, Some(device_session)) => {
                    // A browser on an already-linked device must use that
                    // device's session, even if it has a separate browser token.
                    let device_mac = mac.as_deref().expect("Device session requires a MAC");
                    let token = match generate_browser_token() {
                        Ok(token) => token,
                        Err(_) => {
                            json_error(500, "Could not generate recovery token", res);
                            return;
                        }
                    };
                    if link_device_and_browser_to_session(
                        &device_session,
                        device_mac,
                        &token,
                    )
                    .is_err()
                    {
                        json_error(500, "Could not link browser to device session", res);
                        return;
                    }
                    (Some(device_session), Some(token))
                }
                (Some(token_session), None) => {
                    if let Some(device_mac) = mac.as_deref() {
                        let _ = bind_device_to_session_if_unclaimed(&token_session, device_mac);
                    }
                    (Some(token_session), supplied_token.map(str::to_string))
                }
                (None, None) => (None, None),
            };

        let (session_id, browser_token) = match existing_session_id {
            Some(id) => {
                let Some(token) = existing_browser_token else {
                    json_error(500, "Could not resolve browser recovery token", res);
                    return;
                };
                (id, token)
            }
            None => {
                // No existing browser token or registered device association:
                // create a new session and bind the first observed LAN MAC.
                let token = match generate_browser_token() {
                    Ok(token) => token,
                    Err(_) => {
                        json_error(500, "Could not generate recovery token", res);
                        return;
                    }
                };

                let id = match generate_secure_id() {
                    Ok(id) => id,
                    Err(_) => {
                        json_error(500, "Could not generate session ID", res);
                        return;
                    }
                };

                let session = Session::new(String::new(), req.ip.clone(), now);

                if create_session_without_device(&id, &session, &token).is_err() {
                    json_error(500, "Could not create session", res);
                    return;
                }

                if let Some(device_mac) = mac.as_deref() {
                    let _ = bind_device_to_session_if_unclaimed(&id, device_mac);
                }

                (id, token)
            }
        };

        let _ = crate::utils::db::update_customer_session_ip(&session_id, &req.ip);
        crate::utils::wifi_monitor::record_customer_activity(&session_id);
        if let Err(error) = crate::utils::db::set_session_wifi_connected(&session_id, true) {
            eprintln!("Failed to refresh customer gateway connectivity: {}", error);
        }

        let session = match settle_and_get_session(&session_id, now) {
            Ok(Some(session)) => session,
            Ok(None) => {
                json_error(404, "Session not found", res);
                return;
            }
            Err(_) => {
                json_error(500, "Could not update session", res);
                return;
            }
        };

        let response = serde_json::json!({
            "session_id": session_id,
            "browser_token": browser_token,
            "name": session.name,
            "ip": req.ip,
            "mac": mac,
            "paused": session.paused,
            "pause_attempts": session.pause_attempts,
            "pause_day": session.pause_day,
            "remaining_seconds": session.remaining_seconds,
            "status": session.status(now),
            "now": now
        });

        res.status = 200;
        res.body = response.to_string().into_bytes();
        res.content_type = "application/json".to_string();
    });
}
