use crate::network::server::{Request, Response, Server};
use crate::utils::db::{
    convert_amount_to_time, credit_vendo_payment_for_session, current_timestamp,
    find_session_by_browser_token, generate_secure_id, get_vendo,
    get_vendo_auth_verifier, get_vendo_reservation_for_session, list_vendos,
    next_vendo_payment_sequence, VendoPaymentEvent, VendoPaymentResult,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashSet,
    sync::{LazyLock, Mutex},
    thread,
    time::Duration,
};
use tungstenite::{connect, Message};

static DEMO_AGENT_IDS: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// Starts one local WebSocket device agent for every enabled dummy/test vendo.
/// Each agent performs the same HELLO/CHALLENGE/AUTH handshake as a physical device.
pub fn start_demo_vendo_agents(port: u16) {
    let enabled = std::env::var("LIBREFI_DEMO_MODE")
        .map(|value| value.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if !enabled {
        return;
    }

    let vendos = match list_vendos() {
        Ok(vendos) => vendos,
        Err(error) => {
            eprintln!("[DEMO] Could not list vendos for auto-connect: {}", error);
            return;
        }
    };

    for vendo in vendos {
        if !vendo.enabled || !is_demo_vendo(&vendo.name) {
            continue;
        }

        let mut agents = DEMO_AGENT_IDS.lock().unwrap();
        if !agents.insert(vendo.vendo_id.clone()) {
            continue;
        }

        let vendo_id = vendo.vendo_id;
        thread::spawn(move || loop {
            match demo_vendo_agent_session(port, &vendo_id) {
                Ok(()) => {
                    eprintln!("[DEMO] Vendo {} disconnected; reconnecting", vendo_id);
                }
                Err(error) => {
                    eprintln!("[DEMO] Vendo {} connection failed: {}; retrying", vendo_id, error);
                }
            }
            thread::sleep(Duration::from_secs(2));
        });
    }
}

fn demo_vendo_agent_session(port: u16, vendo_id: &str) -> Result<(), String> {
    let vendo = get_vendo(vendo_id)?
        .ok_or_else(|| "Vendo registration no longer exists".to_string())?;
    if !vendo.enabled || !is_demo_vendo(&vendo.name) {
        return Err("Vendo is disabled or is not a demo vendo".to_string());
    }

    let verifier = get_vendo_auth_verifier(vendo_id)?
        .ok_or_else(|| "Vendo credential is missing or revoked".to_string())?;

    let (mut socket, _) = connect(format!("ws://127.0.0.1:{}/ws/vendo", port))
        .map_err(|error| error.to_string())?;

    socket
        .send(Message::Text(json!({
            "type": "HELLO",
            "vendo_id": vendo_id,
        }).to_string().into()))
        .map_err(|error| error.to_string())?;

    let challenge_text = match socket.read().map_err(|error| error.to_string())? {
        Message::Text(text) => text.to_string(),
        other => return Err(format!("Expected CHALLENGE, received {:?}", other)),
    };
    let challenge_message: serde_json::Value =
        serde_json::from_str(&challenge_text).map_err(|error| error.to_string())?;
    if challenge_message["type"] != "CHALLENGE" {
        return Err("Server did not issue an authentication challenge".to_string());
    }

    let challenge_bytes = STANDARD
        .decode(
            challenge_message["challenge"]
                .as_str()
                .ok_or_else(|| "Challenge payload is missing".to_string())?,
        )
        .map_err(|error| error.to_string())?;
    let challenge: [u8; 32] = challenge_bytes
        .try_into()
        .map_err(|_| "Challenge must contain 32 bytes".to_string())?;

    let proof = crate::utils::crypto::vendo_auth_proof(&verifier, vendo_id, &challenge)?;
    socket
        .send(Message::Text(json!({
            "type": "AUTH",
            "proof": STANDARD.encode(proof),
        }).to_string().into()))
        .map_err(|error| error.to_string())?;

    let auth_text = match socket.read().map_err(|error| error.to_string())? {
        Message::Text(text) => text.to_string(),
        other => return Err(format!("Expected AUTH_OK, received {:?}", other)),
    };
    let auth_message: serde_json::Value =
        serde_json::from_str(&auth_text).map_err(|error| error.to_string())?;
    if auth_message["type"] != "AUTH_OK" {
        return Err("Vendo authentication was rejected".to_string());
    }

    println!("[DEMO] Vendo {} authenticated and connected", vendo_id);

    loop {
        match socket.read() {
            Ok(Message::Ping(payload)) => {
                socket.send(Message::Pong(payload)).map_err(|error| error.to_string())?;
            }
            Ok(Message::Close(_)) | Err(_) => {
                return Err("WebSocket closed".to_string());
            }
            Ok(Message::Text(_)) | Ok(Message::Binary(_)) | Ok(Message::Pong(_)) => {}
            Ok(_) => {}
        }
    }
}

fn demo_allowed(req: &Request, res: &mut Response) -> bool {
    let enabled = std::env::var("LIBREFI_DEMO_MODE")
        .map(|value| value.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let loopback = req.ip.parse::<std::net::IpAddr>()
        .map(|address| address.is_loopback())
        .unwrap_or(false);

    if !enabled || !loopback {
        res.status = 403;
        res.body = json!({
            "ok": false,
            "error": "Local demo mode is disabled or this request is not from localhost"
        }).to_string().into_bytes();
        res.content_type = "application/json".to_string();
        return false;
    }

    true
}

fn is_demo_vendo(name: &str) -> bool {
    let normalized = name.trim().to_ascii_lowercase();
    normalized.contains("dummy") || normalized.starts_with("test-") || normalized.starts_with("test ")
}

fn respond(res: &mut Response, status: u16, value: serde_json::Value) {
    res.status = status;
    res.body = value.to_string().into_bytes();
    res.content_type = "application/json".to_string();
}

#[derive(Deserialize)]
struct DemoPaymentPayload {
    browser_token: String,
    amount: u32,
}

pub fn demo(server: &mut Server) {
    let port = server.port;

    // Localhost-only demo activation starts real authenticated WebSocket agents.
    server.post("/test/vendo/activate", move |req, res| {
        if !demo_allowed(req, res) {
            return;
        }

        start_demo_vendo_agents(port);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let pending = match list_vendos() {
                Ok(vendos) => vendos.into_iter().any(|vendo| {
                    vendo.enabled
                        && is_demo_vendo(&vendo.name)
                        && !crate::routes::ws::state::is_vendo_online(&vendo.vendo_id)
                }),
                Err(error) => {
                    respond(res, 500, json!({"ok": false, "error": error}));
                    return;
                }
            };

            if !pending || std::time::Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }

        let vendos = match list_vendos() {
            Ok(vendos) => vendos,
            Err(error) => {
                respond(res, 500, json!({"ok": false, "error": error}));
                return;
            }
        };

        let activated: Vec<_> = vendos
            .into_iter()
            .filter(|vendo| {
                vendo.enabled
                    && is_demo_vendo(&vendo.name)
                    && crate::routes::ws::state::is_vendo_online(&vendo.vendo_id)
            })
            .map(|vendo| json!({
                "vendo_id": vendo.vendo_id,
                "name": vendo.name,
            }))
            .collect();

        if activated.is_empty() {
            respond(res, 503, json!({
                "ok": false,
                "error": "Demo vendos could not authenticate. Check that their credentials are active."
            }));
            return;
        }

        respond(res, 200, json!({"ok": true, "vendos": activated}));
    });

    // Simulates a coin pulse but uses the exact production reservation,
    // idempotency, sequence, and session-credit transaction.
    server.post("/test/vendo/payment", |req, res| {
        if !demo_allowed(req, res) {
            return;
        }

        let payload: DemoPaymentPayload = match serde_json::from_slice(&req.body) {
            Ok(payload) => payload,
            Err(_) => {
                respond(res, 400, json!({"ok": false, "error": "Invalid demo payment payload"}));
                return;
            }
        };

        if payload.browser_token.len() != 64
            || !payload.browser_token.bytes().all(|byte| byte.is_ascii_hexdigit())
            || payload.amount == 0
            || payload.amount > 1000
        {
            respond(res, 400, json!({"ok": false, "error": "Invalid browser token or demo amount"}));
            return;
        }

        let session_id = match find_session_by_browser_token(&payload.browser_token) {
            Ok(Some(session_id)) => session_id,
            Ok(None) => {
                respond(res, 401, json!({"ok": false, "error": "Customer browser session was not found. Refresh the page and try again."}));
                return;
            }
            Err(error) => {
                respond(res, 500, json!({"ok": false, "error": error}));
                return;
            }
        };

        let reservation = match get_vendo_reservation_for_session(&session_id) {
            Ok(Some(reservation)) => reservation,
            Ok(None) => {
                respond(res, 409, json!({"ok": false, "error": "This customer has no active vendo reservation. Reopen Insert Coin."}));
                return;
            }
            Err(error) => {
                respond(res, 500, json!({"ok": false, "error": error}));
                return;
            }
        };

        let vendo = match get_vendo(&reservation.vendo_id) {
            Ok(Some(vendo)) if is_demo_vendo(&vendo.name) => vendo,
            Ok(_) => {
                respond(res, 403, json!({"ok": false, "error": "Simulated payments are allowed only for dummy/test vendos"}));
                return;
            }
            Err(error) => {
                respond(res, 500, json!({"ok": false, "error": error}));
                return;
            }
        };

        if !crate::routes::ws::state::is_vendo_online(&vendo.vendo_id) {
            respond(res, 409, json!({"ok": false, "error": "Dummy vendo is offline. Reopen Insert Coin to activate demo mode."}));
            return;
        }

        let seconds = convert_amount_to_time(payload.amount);
        if seconds == 0 {
            respond(res, 400, json!({"ok": false, "error": "No configured rate matches this demo coin amount. Check Admin > Rates."}));
            return;
        }

        let sequence = match next_vendo_payment_sequence(&vendo.vendo_id) {
            Ok(sequence) => sequence,
            Err(error) => {
                respond(res, 500, json!({"ok": false, "error": error}));
                return;
            }
        };

        let event = VendoPaymentEvent {
            vendo_id: vendo.vendo_id,
            event_id: match generate_secure_id() {
                Ok(event_id) => event_id,
                Err(error) => {
                    respond(res, 500, json!({"ok": false, "error": error}));
                    return;
                }
            },
            sequence,
            amount: payload.amount,
            pulse_count: 1,
            device_timestamp: current_timestamp(),
        };

        match credit_vendo_payment_for_session(&session_id, seconds as u64, event) {
            Ok(VendoPaymentResult::Credited { session, browser_token, .. }) => {
                let mut notification = json!({
                    "type": "coin",
                    "value": payload.amount,
                    "time": seconds,
                });
                if let Some(code) = session.recovery_voucher_code {
                    notification["recovery_voucher"] = json!(code);
                }
                if let Some(token) = browser_token {
                    notification["browser_token"] = json!(token);
                }
                crate::routes::ws::state::notify_customer_session(&session_id, notification);
                respond(res, 200, json!({
                    "ok": true,
                    "amount": payload.amount,
                    "credited_seconds": seconds,
                }));
            }
            Ok(VendoPaymentResult::Duplicate { original_event_id }) => {
                respond(res, 409, json!({
                    "ok": false,
                    "error": "Duplicate demo payment",
                    "original_event_id": original_event_id,
                }));
            }
            Err(error) => respond(res, 400, json!({"ok": false, "error": error})),
        }
    });
}
