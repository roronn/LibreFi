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
        let device_mac = crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip);
        handle_init(req, res, device_mac);
    });
    server.post("/api/session/status", |req, res| {
        handle_session_status(req, res);
    });
}

fn handle_session_status(
    req: &crate::network::server::Request,
    res: &mut crate::network::server::Response,
) {
    // This endpoint settles and reports the authenticated session without
    // marking the customer connected or recording new Wi-Fi activity.
    let body: serde_json::Value = match serde_json::from_slice(&req.body) {
        Ok(body) => body,
        Err(_) => {
            json_error(400, "A valid browser token is required", res);
            return;
        }
    };
    let supplied_token = body
        .get("browser_token")
        .and_then(serde_json::Value::as_str)
        .filter(|token| token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()));

    let Some(browser_token) = supplied_token else {
        json_error(400, "A valid browser token is required", res);
        return;
    };

    let session_id = match find_session_by_browser_token(browser_token) {
        Ok(Some(id)) => id,
        Ok(None) => {
            json_error(404, "Customer session not found", res);
            return;
        }
        Err(_) => {
            json_error(500, "Could not look up customer session", res);
            return;
        }
    };

    let now = current_timestamp();
    let session = match settle_and_get_session(&session_id, now) {
        Ok(Some(session)) => session,
        Ok(None) => {
            json_error(404, "Customer session not found", res);
            return;
        }
        Err(_) => {
            json_error(500, "Could not update customer session", res);
            return;
        }
    };

    let response = serde_json::json!({
        "remaining_seconds": session.remaining_seconds,
        "paused": session.paused,
        "status": session.status(now),
        "now": now
    });
    res.status = 200;
    res.body = response.to_string().into_bytes();
    res.content_type = "application/json".to_string();
}

fn handle_init(
    req: &crate::network::server::Request,
    res: &mut crate::network::server::Response,
    device_mac: Option<String>,
) {
    let device_mac = device_mac.map(|mac| mac.replace('-', ":").trim().to_ascii_lowercase());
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

    // Prefer the browser's own token. MAC recognition alone must never
    // attach a token-less browser to a credited session; the customer must
    // present the original used voucher through /api/redeem.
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

    // A MAC match is recognition evidence only. It must not silently
    // authorize a browser that has lost its token while the linked session
    // still has credit. The current used voucher must be presented through
    // /api/redeem to recover that session.
    if let Some(mac) = device_mac.as_deref() {
        match find_session_by_mac(mac) {
            Ok(Some(mac_session_id))
                if existing_session_id.as_deref() != Some(mac_session_id.as_str()) =>
            {
                let linked_session = match settle_and_get_session(&mac_session_id, now) {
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
                let browser_session_needs_recovery = match existing_session_id.as_deref() {
                    None => true,
                    Some(browser_session_id) => {
                        match settle_and_get_session(browser_session_id, now) {
                            Ok(Some(session)) => {
                                session.remaining_seconds == 0 || session.expired_at.is_some()
                            }
                            Ok(None) => {
                                json_error(409, "This browser session is unavailable", res);
                                return;
                            }
                            Err(_) => {
                                json_error(500, "Could not check this browser session", res);
                                return;
                            }
                        }
                    }
                };
                let within_disconnect_grace = linked_session.disconnected_at.is_some_and(|at| {
                    now.saturating_sub(at) < crate::utils::db::configured_wifi_grace_seconds()
                });
                if browser_session_needs_recovery
                    && (linked_session.remaining_seconds > 0 && linked_session.expired_at.is_none()
                        || within_disconnect_grace)
                {
                    json_error(
                        409,
                        "This device requires its original used voucher for recovery.",
                        res,
                    );
                    return;
                }
            }
            Ok(_) => {}
            Err(_) => {
                json_error(500, "Could not check the device session", res);
                return;
            }
        }
    }

    // A browser may already have an older, empty session from before
    // cross-browser recognition was enabled. If its own session has no
    // remaining credit, prefer the one active session linked to this MAC.
    if let (Some(browser_session_id), Some(normalized_mac)) =
        (existing_session_id.as_deref(), device_mac.as_deref())
    {
        match find_session_by_mac(normalized_mac) {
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

                if browser_session.remaining_seconds == 0 || browser_session.expired_at.is_some() {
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
                    let within_disconnect_grace =
                        device_session
                            .disconnected_at
                            .is_some_and(|disconnected_at| {
                                now.saturating_sub(disconnected_at)
                                    < crate::utils::db::configured_wifi_grace_seconds()
                            });
                    let device_session_active =
                        device_session.wifi_connected || within_disconnect_grace;

                    if device_session.remaining_seconds > 0
                        && device_session.expired_at.is_none()
                        && device_session_active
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
                            normalized_mac,
                            &token,
                        )
                        .is_err()
                        {
                            json_error(
                                409,
                                "Could not link this browser to the existing device session",
                                res,
                            );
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
            if let Some(mac) = device_mac.as_deref() {
                let _ = bind_device_to_session_if_unclaimed(&id, mac);
            }
            let token =
                resolved_browser_token.unwrap_or_else(|| supplied_token.unwrap().to_string());
            (id, token)
        }
        None => {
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
                        json_error(
                            409,
                            "This device's previous session is no longer available. Use its original recovery voucher if eligible.",
                            res,
                        );
                        return;
                    }
                    Err(_) => {
                        json_error(500, "Could not check the linked device session", res);
                        return;
                    }
                };

                // A stale wifi_connected flag must not keep a zero-credit
                // session locked to its old device mapping indefinitely.
                let within_disconnect_grace =
                    session.disconnected_at.is_some_and(|disconnected_at| {
                        now.saturating_sub(disconnected_at)
                            < crate::utils::db::configured_wifi_grace_seconds()
                    });
                let session_active = session.wifi_connected || within_disconnect_grace;

                if session.expired_at.is_some() || session.remaining_seconds == 0 {
                    if within_disconnect_grace {
                        json_error(
                            409,
                            "This session requires its original used voucher for recovery.",
                            res,
                        );
                        return;
                    }

                    let Some(mac) = device_mac.as_deref() else {
                        json_error(409, "Device recognition is unavailable", res);
                        return;
                    };
                    let token = match generate_browser_token() {
                        Ok(token) => token,
                        Err(_) => {
                            json_error(500, "Could not generate browser token", res);
                            return;
                        }
                    };
                    let new_id = match generate_secure_id() {
                        Ok(id) => id,
                        Err(_) => {
                            json_error(500, "Could not generate session ID", res);
                            return;
                        }
                    };
                    let new_session = Session::new(String::new(), req.ip.clone(), now);
                    if create_session_without_device(&new_id, &new_session, &token).is_err() {
                        json_error(500, "Could not create a fresh customer session", res);
                        return;
                    }
                    match crate::utils::db::replace_device_session_if_inactive(mac, &new_id, now) {
                        Ok(true) => (new_id, token),
                        Ok(false) => {
                            json_error(
                                409,
                                "The previous device session is still active and cannot be replaced.",
                                res,
                            );
                            return;
                        }
                        Err(_) => {
                            json_error(500, "Could not release the expired device session", res);
                            return;
                        }
                    }
                } else {
                    if !session_active {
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
                        json_error(
                            409,
                            "Could not link this browser to the existing device session",
                            res,
                        );
                        return;
                    }

                    (id, token)
                }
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
    if let Err(error) =
        crate::utils::db::reconnect_authenticated_customer_session(&session_id, now)
    {
        json_error(409, &error, res);
        return;
    }
    if let Ok(Some(logical_device_id)) =
        crate::utils::customer_identity::customer_device_key_for_browser_token(
            &session_id,
            &browser_token,
        )
    {
        crate::utils::wifi_monitor::record_device_activity(&session_id, &logical_device_id);
        if let Err(error) =
            crate::utils::customer_identity::refresh_customer_session_authorization(&session_id)
        {
            eprintln!(
                "Failed to refresh authenticated customer device authorization: {}",
                error
            );
        }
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
        "mac": device_mac,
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::db::{
        Session, create_session_without_device, find_session_by_browser_token,
        generate_browser_token, generate_secure_id, init_test_db_once,
        link_device_and_browser_to_session,
    };
    use std::collections::HashMap;

    fn test_mac() -> String {
        let id = generate_secure_id().unwrap();
        format!(
            "02:{}:{}:{}:{}:{}",
            &id[0..2],
            &id[2..4],
            &id[4..6],
            &id[6..8],
            &id[8..10]
        )
    }

    fn create_test_session(remaining_seconds: u64, token: &str) -> String {
        let now = current_timestamp();
        let id = generate_secure_id().unwrap();
        let mut session = Session::new("Session test".to_string(), "192.0.2.10".to_string(), now);
        session.remaining_seconds = remaining_seconds;
        create_session_without_device(&id, &session, token).unwrap();
        id
    }

    fn request(query: &str) -> crate::network::server::Request {
        crate::network::server::Request {
            body: Vec::new(),
            method: "GET".to_string(),
            headers: HashMap::new(),
            ip: "192.0.2.10".to_string(),
            query: query.to_string(),
        }
    }

    fn response() -> crate::network::server::Response {
        crate::network::server::Response {
            status: 404,
            body: Vec::new(),
            content_type: "application/json".to_string(),
            headers: HashMap::new(),
        }
    }

    #[test]
    fn empty_browser_session_reuses_active_mac_linked_session() {
        init_test_db_once();

        let mac = test_mac();
        let original_token = generate_browser_token().unwrap();
        let original_session = create_test_session(3_600, &original_token);
        link_device_and_browser_to_session(&original_session, &mac, &original_token).unwrap();

        let empty_token = generate_browser_token().unwrap();
        let empty_session = create_test_session(0, &empty_token);
        let req = request(&format!("browser_token={empty_token}"));
        let mut res = response();

        handle_init(&req, &mut res, Some(mac));

        assert_eq!(res.status, 409);
        let body: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("original used voucher")
        );
        assert_eq!(
            find_session_by_browser_token(&empty_token)
                .unwrap()
                .as_deref(),
            Some(empty_session.as_str())
        );
        assert_eq!(
            find_session_by_browser_token(&original_token)
                .unwrap()
                .as_deref(),
            Some(original_session.as_str())
        );
    }

    #[test]
    fn new_browser_without_token_reuses_active_mac_linked_session() {
        init_test_db_once();

        let mac = test_mac();
        let original_token = generate_browser_token().unwrap();
        let original_session = create_test_session(3_600, &original_token);
        link_device_and_browser_to_session(&original_session, &mac, &original_token).unwrap();

        let req = request("_=test");
        let mut res = response();
        handle_init(&req, &mut res, Some(mac));

        assert_eq!(res.status, 409);
        let body: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("original used voucher")
        );
        assert_eq!(
            find_session_by_browser_token(&original_token)
                .unwrap()
                .as_deref(),
            Some(original_session.as_str())
        );
    }

    #[test]
    fn active_browser_session_is_not_merged_with_another_mac_linked_session() {
        init_test_db_once();

        let mac = test_mac();
        let own_token = generate_browser_token().unwrap();
        let own_session = create_test_session(1_800, &own_token);
        let device_token = generate_browser_token().unwrap();
        let device_session = create_test_session(3_600, &device_token);
        link_device_and_browser_to_session(&device_session, &mac, &device_token).unwrap();

        let req = request(&format!("browser_token={own_token}"));
        let mut res = response();
        handle_init(&req, &mut res, Some(mac));

        assert_eq!(res.status, 200);
        let body: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        assert_eq!(body["session_id"], own_session);
        assert_eq!(body["browser_token"], own_token);
        assert_ne!(body["session_id"], device_session);
    }

    #[test]
    fn a_mac_cannot_be_reassigned_to_a_different_session() {
        init_test_db_once();

        let mac = test_mac();
        let first_token = generate_browser_token().unwrap();
        let first_session = create_test_session(1_800, &first_token);
        link_device_and_browser_to_session(&first_session, &mac, &first_token).unwrap();

        let second_token = generate_browser_token().unwrap();
        let second_session = create_test_session(1_800, &second_token);
        let attempted_token = generate_browser_token().unwrap();

        assert!(
            link_device_and_browser_to_session(&second_session, &mac, &attempted_token).is_err()
        );
        assert_eq!(
            crate::utils::db::find_session_by_mac(&mac)
                .unwrap()
                .as_deref(),
            Some(first_session.as_str())
        );
        assert_eq!(
            find_session_by_browser_token(&attempted_token).unwrap(),
            None
        );
        assert_eq!(
            find_session_by_browser_token(&second_token)
                .unwrap()
                .as_deref(),
            Some(second_session.as_str())
        );
    }

    #[test]
    fn inactive_mac_linked_session_can_start_a_fresh_session() {
        init_test_db_once();

        let mac = test_mac();
        let original_token = generate_browser_token().unwrap();
        let original_session = create_test_session(0, &original_token);
        let now = current_timestamp();
        let mut expired = crate::utils::db::get_session(&original_session)
            .unwrap()
            .unwrap();
        // Simulate a stale connected flag left behind after the session ran out.
        expired.wifi_connected = true;
        expired.disconnected_at =
            Some(now.saturating_sub(crate::utils::db::configured_wifi_grace_seconds() + 1));
        expired.last_accounted_at = expired.disconnected_at.unwrap();
        expired.expired_at = Some(now.saturating_sub(1));

        let db = crate::utils::db::get_db();
        let txn = db.begin_write().unwrap();
        {
            let mut sessions = txn.open_table(crate::utils::db::SESSIONS_TABLE).unwrap();
            let json = serde_json::to_string(&expired).unwrap();
            sessions
                .insert(original_session.as_str(), json.as_str())
                .unwrap();
        }
        txn.commit().unwrap();
        link_device_and_browser_to_session(&original_session, &mac, &original_token).unwrap();

        let req = request("_=test");
        let mut res = response();
        handle_init(&req, &mut res, Some(mac.clone()));

        assert_eq!(res.status, 200);
        let body: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        let new_session = body["session_id"].as_str().unwrap();
        assert_ne!(new_session, original_session);
        assert_eq!(
            crate::utils::db::find_session_by_mac(&mac)
                .unwrap()
                .as_deref(),
            Some(new_session)
        );
        assert_eq!(
            find_session_by_browser_token(&original_token)
                .unwrap()
                .as_deref(),
            Some(original_session.as_str())
        );
    }

    #[test]
    fn expired_mac_linked_session_requires_voucher_recovery() {
        init_test_db_once();

        let mac = test_mac();
        let original_token = generate_browser_token().unwrap();
        let original_session = create_test_session(3_600, &original_token);
        let mut disconnected = crate::utils::db::get_session(&original_session)
            .unwrap()
            .unwrap();
        let now = current_timestamp();
        disconnected.wifi_connected = false;
        disconnected.disconnected_at =
            Some(now.saturating_sub(crate::utils::db::configured_wifi_grace_seconds() + 1));
        disconnected.last_accounted_at = disconnected.disconnected_at.unwrap();
        let db = crate::utils::db::get_db();
        let txn = db.begin_write().unwrap();
        {
            let mut sessions = txn.open_table(crate::utils::db::SESSIONS_TABLE).unwrap();
            let json = serde_json::to_string(&disconnected).unwrap();
            sessions
                .insert(original_session.as_str(), json.as_str())
                .unwrap();
        }
        txn.commit().unwrap();
        link_device_and_browser_to_session(&original_session, &mac, &original_token).unwrap();

        let req = request("_=test");
        let mut res = response();
        handle_init(&req, &mut res, Some(mac));

        assert_eq!(res.status, 409);
    }
    #[test]
    fn session_status_sync_does_not_mark_customer_connected_or_record_activity() {
        init_test_db_once();

        let browser_token = generate_browser_token().unwrap();
        let session_id = create_test_session(3_600, &browser_token);
        let before = crate::utils::db::get_session(&session_id).unwrap().unwrap();

        let mut req = request("");
        req.method = "POST".to_string();
        req.body = serde_json::json!({ "browser_token": browser_token })
            .to_string()
            .into_bytes();
        let mut res = response();
        handle_session_status(&req, &mut res);

        assert_eq!(res.status, 200);
        let body: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        assert!(body["remaining_seconds"].as_u64().is_some());
        assert_eq!(body["paused"], before.paused);

        let after = crate::utils::db::get_session(&session_id).unwrap().unwrap();
        assert_eq!(after.wifi_connected, before.wifi_connected);
        assert_eq!(after.disconnected_at, before.disconnected_at);
    }

    #[test]
    fn session_status_rejects_missing_or_invalid_browser_token() {
        init_test_db_once();

        let mut req = request("");
        req.method = "POST".to_string();
        req.body = br#"{"browser_token":"invalid"}"#.to_vec();
        let mut res = response();
        handle_session_status(&req, &mut res);

        assert_eq!(res.status, 400);
    }
}
