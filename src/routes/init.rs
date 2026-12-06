use crate::network::server::Server;
use crate::utils::db::{
    Session, bind_device_to_session_if_unclaimed, create_session_without_device, current_timestamp,
    find_session_by_browser_token, find_session_by_mac, generate_browser_token, generate_secure_id,
    link_device_and_browser_to_session, settle_and_get_session,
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

        // Prefer the browser's own token. If another browser on the same
        // network device has no token, best-effort MAC recognition can attach
        // a fresh browser token to the one existing session.
        let mut existing_session_id = if let Some(token) = supplied_token {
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
        let mut resolved_browser_token = supplied_token.map(str::to_string);

        // A browser may already have an older, empty session from before
        // cross-browser recognition was enabled. If its own session has no
        // remaining credit, prefer the one active session linked to this MAC.
        if let (Some(browser_session_id), Some(mac)) = (
            existing_session_id.as_deref(),
            crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip),
        ) {
            let normalized_mac = mac.trim().to_ascii_lowercase();
            match find_session_by_mac(&normalized_mac) {
                Ok(Some(device_session_id)) if device_session_id != browser_session_id => {
                    let browser_session = match settle_and_get_session(browser_session_id, now) {
                        Ok(Some(session)) => session,
                        Ok(None) => {
                            json_error(500, "Could not load this browser session", res);
                            return;
                        }
                        Err(_) => {
                            json_error(500, "Could not update this browser session", res);
                            return;
                        }
                    };

                    if browser_session.remaining_seconds == 0
                        || browser_session.expired_at.is_some()
                    {
                        let device_session = match settle_and_get_session(&device_session_id, now) {
                            Ok(Some(session)) => session,
                            Ok(None) => {
                                json_error(409, "The linked device session is unavailable", res);
                                return;
                            }
                            Err(_) => {
                                json_error(500, "Could not check the linked device session", res);
                                return;
                            }
                        };
                        let within_disconnect_grace = device_session.wifi_connected
                            || device_session.disconnected_at.is_some_and(|disconnected_at| {
                                now.saturating_sub(disconnected_at)
                                    < crate::utils::db::configured_wifi_grace_seconds()
                            });

                        if device_session.remaining_seconds > 0
                            && device_session.expired_at.is_none()
                            && within_disconnect_grace
                        {
                            let token = match generate_browser_token() {
                                Ok(token) => token,
                                Err(_) => {
                                    json_error(500, "Could not generate browser recovery token", res);
                                    return;
                                }
                            };
                            if link_device_and_browser_to_session(
                                &device_session_id,
                                &normalized_mac,
                                &token,
                            )
                            .is_err()
                            {
                                json_error(409, "Could not link this browser to the existing device session", res);
                                return;
                            }
                            existing_session_id = Some(device_session_id);
                            resolved_browser_token = Some(token);
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => {
                    json_error(500, "Could not check the device session", res);
                    return;
                }
            }
        }

        let (session_id, browser_token) = match existing_session_id {
            Some(id) => {
                if let Some(mac) = crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip) {
                    let _ = bind_device_to_session_if_unclaimed(&id, &mac);
                }
                let token = resolved_browser_token
                    .unwrap_or_else(|| supplied_token.unwrap().to_string());
                (id, token)
            }
            None => {
                let device_mac =
                    crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip)
                        .map(|mac| mac.trim().to_ascii_lowercase());

                let linked_session_id = if let Some(mac) = device_mac.as_deref() {
                    match find_session_by_mac(mac) {
                        Ok(id) => id,
                        Err(_) => {
                            json_error(500, "Could not check the device session", res);
                            return;
                        }
                    }
                } else {
                    None
                };

                if let Some(id) = linked_session_id {
                    let session = match settle_and_get_session(&id, now) {
                        Ok(Some(session)) => session,
                        Ok(None) => {
                            json_error(409, "This device's previous session is no longer available. Use its original recovery voucher if eligible.", res);
                            return;
                        }
                        Err(_) => {
                            json_error(500, "Could not check the linked device session", res);
                            return;
                        }
                    };

                    let within_disconnect_grace = session.wifi_connected
                        || session.disconnected_at.is_some_and(|disconnected_at| {
                            now.saturating_sub(disconnected_at)
                                < crate::utils::db::configured_wifi_grace_seconds()
                        });

                    if session.expired_at.is_some()
                        || session.remaining_seconds == 0
                        || !within_disconnect_grace
                    {
                        json_error(
                            409,
                            "This session requires its original used voucher for recovery.",
                            res,
                        );
                        return;
                    }

                    let token = match generate_browser_token() {
                        Ok(token) => token,
                        Err(_) => {
                            json_error(500, "Could not generate browser recovery token", res);
                            return;
                        }
                    };
                    let Some(mac) = device_mac.as_deref() else {
                        json_error(409, "Device recognition is unavailable", res);
                        return;
                    };
                    if link_device_and_browser_to_session(&id, mac, &token).is_err() {
                        json_error(409, "Could not link this browser to the existing device session", res);
                        return;
                    }

                    (id, token)
                } else {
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

                    if let Some(mac) = device_mac.as_deref() {
                        let _ = bind_device_to_session_if_unclaimed(&id, mac);
                    }

                    (id, token)
                }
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
