use crate::network::server::Server;
use crate::utils::db::{
    SESSIONS_TABLE, Session, VENDO_RESERVATIONS_TABLE, VendoReservation, current_timestamp,
    find_session_by_browser_token, get_db,
};
use crate::utils::get_mac_from_ip::get_mac_from_ip;
use redb::ReadableTable;
use serde::Deserialize;

#[derive(Deserialize)]
struct PlayPauseRequest {
    browser_token: String,
}

fn is_valid_browser_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_valid_mac(mac: &str) -> bool {
    let parts: Vec<&str> = mac.split(':').collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|part| part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

pub fn play_pause(server: &mut Server) {
    server.post("/api/play_pause", |req, res| {
        let body: PlayPauseRequest = match serde_json::from_slice(&req.body) {
            Ok(body) => body,
            Err(_) => {
                res.status = 400;
                res.body = b"{\"error\":\"Browser token is required\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };

        if !is_valid_browser_token(&body.browser_token) {
            res.status = 401;
            res.body = b"{\"error\":\"Customer authentication required\"}".to_vec();
            res.content_type = "application/json".to_string();
            return;
        }

        // Session ownership is established by the browser token, never by MAC.
        let session_id = match find_session_by_browser_token(&body.browser_token) {
            Ok(Some(id)) => id,
            Ok(None) => {
                res.status = 401;
                res.body = b"{\"error\":\"Customer authentication required\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
            Err(_) => {
                res.status = 500;
                res.body = b"{\"error\":\"Could not find session\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };

        // Resolve the physical device bound to this browser token. A device
        // may pause the shared session only when no other registered device
        // has recent gateway traffic.
        let current_device_key = match crate::utils::customer_identity::customer_device_key_for_browser_token(&body.browser_token) {
            Ok(key) => key,
            Err(_) => {
                res.status = 500;
                res.body = b"{\"error\":\"Could not verify customer device\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };

        let session_is_paused = match find_session_by_browser_token(&body.browser_token) {
            Ok(Some(_)) => {
                let db = get_db();
                let txn = match db.begin_read() {
                    Ok(txn) => txn,
                    Err(_) => {
                        res.status = 500;
                        res.body = b"{\"error\":\"Could not read session\"}".to_vec();
                        res.content_type = "application/json".to_string();
                        return;
                    }
                };
                let table = match txn.open_table(SESSIONS_TABLE) {
                    Ok(table) => table,
                    Err(_) => {
                        res.status = 500;
                        res.body = b"{\"error\":\"Could not read session\"}".to_vec();
                        res.content_type = "application/json".to_string();
                        return;
                    }
                };
                match table.get(session_id.as_str()) {
                    Ok(Some(value)) => match serde_json::from_str::<Session>(value.value()) {
                        Ok(session) => session.paused,
                        Err(_) => {
                            res.status = 500;
                            res.body = b"{\"error\":\"Corrupted session record\"}".to_vec();
                            res.content_type = "application/json".to_string();
                            return;
                        }
                    },
                    _ => {
                        res.status = 404;
                        res.body = b"{\"error\":\"Session not found\"}".to_vec();
                        res.content_type = "application/json".to_string();
                        return;
                    }
                }
            }
            _ => {
                res.status = 401;
                res.body = b"{\"error\":\"Customer authentication required\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };

        if !session_is_paused
            && crate::utils::wifi_monitor::has_other_active_device(
                &session_id,
                current_device_key.as_deref(),
            )
        {
            res.status = 409;
            res.body = b"{\"error\":\"Another registered device is currently connected. Disconnect it before pausing this shared session.\"}".to_vec();
            res.content_type = "application/json".to_string();
            return;
        }

        // Capture the pause/resume time before any optional network lookup.
        // MAC is used only for local firewall enforcement, never to select
        // or authenticate the customer's session.
        let now = current_timestamp();
        let db = get_db();
        let write_txn = match db.begin_write() {
            Ok(txn) => txn,
            Err(_) => {
                res.status = 500;
                res.body = b"{\"error\":\"Could not update session\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };

        let mut session: Session = {
            let table = match write_txn.open_table(SESSIONS_TABLE) {
                Ok(table) => table,
                Err(_) => {
                    res.status = 500;
                    res.body = b"{\"error\":\"Could not open session table\"}".to_vec();
                    res.content_type = "application/json".to_string();
                    return;
                }
            };
            match table.get(session_id.as_str()) {
                Ok(Some(value)) => match serde_json::from_str(value.value()) {
                    Ok(value) => value,
                    Err(_) => {
                        res.status = 500;
                        res.body = b"{\"error\":\"Corrupted session record\"}".to_vec();
                        res.content_type = "application/json".to_string();
                        return;
                    }
                },
                Ok(None) => {
                    res.status = 404;
                    res.body = b"{\"error\":\"Session not found\"}".to_vec();
                    res.content_type = "application/json".to_string();
                    return;
                }
                Err(_) => {
                    res.status = 500;
                    res.body = b"{\"error\":\"Could not read session\"}".to_vec();
                    res.content_type = "application/json".to_string();
                    return;
                }
            }
        };

        let paused = !session.paused;
        let remaining_before = session.remaining_seconds;
        let wifi_connected_before = session.wifi_connected;
        let disconnected_at_before = session.disconnected_at;
        let last_accounted_at_before = session.last_accounted_at;

        session.set_paused(paused, now);
        session.set_wifi_connected(true, now);
        if let Ok(ip) = req.ip.parse::<std::net::Ipv4Addr>() {
            session.ip = ip.to_string();
        }

        let action = if paused { "pause" } else { "play" };
        let remaining_seconds = session.remaining_seconds;
        let seconds_deducted = remaining_before.saturating_sub(remaining_seconds);
        let pause_attempts = session.pause_attempts;
        let session_json = match serde_json::to_string(&session) {
            Ok(value) => value,
            Err(_) => {
                res.status = 500;
                res.body = b"{\"error\":\"Could not serialize session\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };

        {
            let mut table = match write_txn.open_table(SESSIONS_TABLE) {
                Ok(table) => table,
                Err(_) => {
                    res.status = 500;
                    res.body = b"{\"error\":\"Could not open session table\"}".to_vec();
                    res.content_type = "application/json".to_string();
                    return;
                }
            };
            if table.insert(session_id.as_str(), session_json.as_str()).is_err() {
                res.status = 500;
                res.body = b"{\"error\":\"Could not save session\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        }

        // Close the acceptor on expiry but keep the reservation assigned
        // until the vendo drains and acknowledges all durable pending payments.
        if session.remaining_seconds == 0 {
            let matching_reservations = {
                let reservations = match write_txn.open_table(VENDO_RESERVATIONS_TABLE) {
                    Ok(table) => table,
                    Err(_) => {
                        res.status = 500;
                        res.body = b"{\"error\":\"Could not open reservation table\"}".to_vec();
                        res.content_type = "application/json".to_string();
                        return;
                    }
                };

                match reservations.iter() {
                    Ok(entries) => {
                        let mut updates = Vec::new();
                        for entry in entries {
                            let (key, value) = match entry {
                                Ok(entry) => entry,
                                Err(_) => {
                                    res.status = 500;
                                    res.body = b"{\"error\":\"Could not read reservations\"}".to_vec();
                                    res.content_type = "application/json".to_string();
                                    return;
                                }
                            };
                            let mut reservation: VendoReservation =
                                match serde_json::from_str(value.value()) {
                                    Ok(value) => value,
                                    Err(_) => {
                                        res.status = 500;
                                        res.body = b"{\"error\":\"Corrupted reservation record\"}".to_vec();
                                        res.content_type = "application/json".to_string();
                                        return;
                                    }
                                };
                            if reservation.session_id == session_id {
                                reservation.closing = true;
                                updates.push((key.value().to_string(), reservation));
                            }
                        }
                        updates
                    }
                    Err(_) => {
                        res.status = 500;
                        res.body = b"{\"error\":\"Could not read reservations\"}".to_vec();
                        res.content_type = "application/json".to_string();
                        return;
                    }
                }
            };

            let mut reservations = match write_txn.open_table(VENDO_RESERVATIONS_TABLE) {
                Ok(table) => table,
                Err(_) => {
                    res.status = 500;
                    res.body = b"{\"error\":\"Could not update reservations\"}".to_vec();
                    res.content_type = "application/json".to_string();
                    return;
                }
            };
            for (vendo_id, reservation) in matching_reservations {
                let encoded = match serde_json::to_string(&reservation) {
                    Ok(value) => value,
                    Err(_) => {
                        res.status = 500;
                        res.body = b"{\"error\":\"Could not encode reservation\"}".to_vec();
                        res.content_type = "application/json".to_string();
                        return;
                    }
                };
                if reservations.insert(vendo_id.as_str(), encoded.as_str()).is_err() {
                    res.status = 500;
                    res.body = b"{\"error\":\"Could not close reservation\"}".to_vec();
                    res.content_type = "application/json".to_string();
                    return;
                }
            }
        }

        if write_txn.commit().is_err() {
            res.status = 500;
            res.body = b"{\"error\":\"Could not commit session update\"}".to_vec();
            res.content_type = "application/json".to_string();
            return;
        }

        if let Err(error) = crate::utils::customer_identity::refresh_customer_session_authorization(&session_id) {
            crate::debug_eprintln!("Could not refresh customer device internet authorization after session state change: {error}");
        }

        // Resolve the client MAC only after the pause timestamp and session
        // state have been committed, so ARP/system lookup latency cannot
        // consume additional customer time before PAUSE takes effect.
        let mac = get_mac_from_ip(&req.ip).filter(|value| is_valid_mac(value));

        crate::debug_println!(
            "-> [{}] session={} mac={:?} paused={} remaining_before={} remaining_after={} seconds_deducted={} wifi_connected_before={} disconnected_at_before={:?} last_accounted_at_before={} request_now={} last_accounted_at_after={} pause_attempts={}",
            action,
            session_id,
            mac,
            session.paused,
            remaining_before,
            remaining_seconds,
            seconds_deducted,
            wifi_connected_before,
            disconnected_at_before,
            last_accounted_at_before,
            now,
            session.last_accounted_at,
            session.pause_attempts
        );

        #[cfg(not(windows))]
        if let Some(mac) = mac.as_deref() {
            if session.paused || session.remaining_seconds == 0 {
                let cmd = format!("nft delete element inet librefi allowed_macs {{ {} }}", mac);
                let _ = crate::utils::setup_captive_portal::run_sh_cmd(&cmd, true);
            } else {
                let cmd = format!(
                    "nft add element inet librefi allowed_macs {{ {} timeout {}s }}",
                    mac, session.remaining_seconds
                );
                let _ = crate::utils::setup_captive_portal::run_sh_cmd(&cmd, true);
            }
        }

        res.status = 200;
        res.body = serde_json::json!({
            "action": action,
            "paused": session.paused,
            "pause_attempts": pause_attempts,
            "remaining_seconds": remaining_seconds,
            "now": now,
        }).to_string().into_bytes();
        res.content_type = "application/json".to_string();
    });
}
