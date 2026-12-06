use crate::network::server::Server;
use crate::utils::db::{
    Session, bind_device_to_session_if_unclaimed, create_session_without_device, current_timestamp,
    find_session_by_browser_token, find_session_by_mac, generate_browser_token, generate_secure_id,
    settle_and_get_session,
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

        // A browser token is the only credential that can restore an existing
        // customer session. MAC associations are recorded as supporting
        // evidence, but never restore or claim an existing session.
        let existing_session_id = if let Some(token) = supplied_token {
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

        if let Some(existing_id) = existing_session_id.as_deref() {
            if let Some(mac) = crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip) {
                let _ = bind_device_to_session_if_unclaimed(existing_id, &mac);
            }
        }

        let (session_id, browser_token) = match existing_session_id {
            Some(id) => (id, supplied_token.unwrap().to_string()),
            None => {
                // Do not silently create a second session when this device
                // already has a registered session. The MAC association is
                // only used to block duplicate creation; it never authenticates
                // this browser or grants access to the existing session.
                if let Some(mac) = crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip) {
                    match find_session_by_mac(&mac) {
                        Ok(Some(_)) => {
                            json_error(
                                409,
                                "This device is already linked to an existing customer session. Continue in the browser where that session was started.",
                                res,
                            );
                            return;
                        }
                        Ok(None) => {}
                        Err(_) => {
                            json_error(500, "Could not check the device session", res);
                            return;
                        }
                    }
                }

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
                if let Some(mac) = crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip) {
                    let _ = bind_device_to_session_if_unclaimed(&id, &mac);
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
