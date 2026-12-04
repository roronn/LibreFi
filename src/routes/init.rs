use crate::network::server::Server;
use crate::utils::db::{
    Session, bind_device_to_session_if_unclaimed, create_session_without_device, current_timestamp,
    find_session_by_browser_token, find_session_by_mac, session_has_device_association,
    generate_browser_token, generate_secure_id, settle_and_get_session,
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

        let current_mac = crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip)
            .map(|mac| mac.trim().to_ascii_lowercase());

        // A browser token may restore a session only from its already-registered
        // device. This prevents a copied bearer token from being accepted by a
        // different LAN device.
        let existing_session_id = if let Some(token) = supplied_token {
            match find_session_by_browser_token(token) {
                Ok(Some(id)) => {
                    let has_registered_device = match session_has_device_association(&id) {
                        Ok(value) => value,
                        Err(_) => { json_error(500, "Could not verify registered customer device", res); return; }
                    };
                    if has_registered_device {
                        let Some(mac) = current_mac.as_deref() else {
                            json_error(403, "Customer device could not be verified. Enter your original voucher to recover this session.", res); return;
                        };
                        match find_session_by_mac(mac) {
                            Ok(Some(registered_id)) if registered_id == id => {}
                            _ => { json_error(403, "This browser token is not registered to this device. Enter your original voucher to recover the session.", res); return; }
                        }
                    }
                    Some(id)
                }
                Ok(None) => None,
                Err(_) => {
                    json_error(500, "Could not look up browser session", res);
                    return;
                }
            }
        } else {
            None
        };

        if existing_session_id.is_none() {
            if let Some(mac) = current_mac.as_deref() {
                match find_session_by_mac(mac) {
                    Ok(Some(_)) => { json_error(409, "An existing customer session is registered to this device. Enter your original voucher to recover it; a new session was not created.", res); return; }
                    Ok(None) => {}
                    Err(_) => { json_error(500, "Could not check registered customer device", res); return; }
                }
            }
        }

        if let Some(existing_id) = existing_session_id.as_deref() {
            if let Some(mac) = current_mac.as_deref() {
                let _ = bind_device_to_session_if_unclaimed(existing_id, mac);
            }
        }

        let (session_id, browser_token) = match existing_session_id {
            Some(id) => (id, supplied_token.unwrap().to_string()),
            None => {
                // Unknown, missing, or malformed tokens cannot claim an
                // existing session. Issue a fresh token and create a new one.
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

                // Record the first server-observed device association for this
                // newly-created session. Never overwrite an existing MAC link:
                // a new browser on the same phone must not steal or replace it.
                if let Some(mac) = current_mac.as_deref() {
                    let _ = bind_device_to_session_if_unclaimed(&id, mac);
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
            "mac": crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip),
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
