use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    response::IntoResponse,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{Duration, timeout};

use crate::utils::db::{
    Vendo, find_session_by_browser_token, get_session, get_vendo,
    get_vendo_reservation_for_session, list_available_vendos,
    mark_vendo_reservation_closing_for_session, reserve_vendo_for_customer_session,
    set_session_wifi_connected,
};

const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_MESSAGE_BYTES: usize = 2048;

#[derive(Deserialize)]
struct CustomerMessage {
    #[serde(rename = "type")]
    msg_type: String,
    value: Option<Value>,
    vendo_id: Option<String>,
}

fn unregister_customer_and_update_connectivity(session_id: &str, connection_id: u64) {
    if crate::routes::ws::state::unregister_customer_connection(session_id, connection_id) {
        if let Err(error) = set_session_wifi_connected(session_id, false) {
            eprintln!("Failed to persist customer disconnect state: {}", error);
        }
    }
}

fn valid_browser_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

async fn receive_text(socket: &mut WebSocket) -> Result<String, ()> {
    match timeout(AUTH_TIMEOUT, socket.recv()).await {
        Ok(Some(Ok(Message::Text(text)))) => {
            let text = text.to_string();
            if text.len() > MAX_MESSAGE_BYTES {
                return Err(());
            }
            Ok(text)
        }
        _ => Err(()),
    }
}

async fn send_json(socket: &mut WebSocket, value: Value) -> Result<(), ()> {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .map_err(|_| ())
}

async fn close_socket(socket: &mut WebSocket) {
    let _ = socket.send(Message::Close(None)).await;
}

enum VendoDiscoveryPlan {
    NoneAvailable,
    AutoAssign(Vendo),
    Choose(Vec<Vendo>),
}

fn plan_vendo_discovery(mut available: Vec<Vendo>) -> VendoDiscoveryPlan {
    match available.len() {
        0 => VendoDiscoveryPlan::NoneAvailable,
        1 => VendoDiscoveryPlan::AutoAssign(available.remove(0)),
        _ => VendoDiscoveryPlan::Choose(available),
    }
}

fn existing_vendo_assignment(session_id: &str) -> Result<Option<Value>, String> {
    let reservation = match get_vendo_reservation_for_session(session_id)? {
        Some(reservation) if !reservation.closing => reservation,
        Some(_) | None => return Ok(None),
    };

    // A reservation belongs to this authenticated session. Preserve it across
    // browser reconnects even if the vendo was subsequently disabled or went
    // offline; an existing reservation is allowed to finish.
    let vendo = get_vendo(&reservation.vendo_id)?
        .ok_or_else(|| "Reserved vendo record no longer exists".to_string())?;

    Ok(Some(json!({
        "type": "VENDO_ASSIGNED",
        "vendo_id": reservation.vendo_id,
        "vendo_name": vendo.name,
    })))
}

async fn restore_existing_vendo_reservation(
    socket: &mut WebSocket,
    session_id: &str,
) -> Result<bool, ()> {
    let assignment = existing_vendo_assignment(session_id)
        .map_err(|error| {
            eprintln!("Failed to restore customer vendo reservation: {}", error);
        })
        .map_err(|_| ())?;

    match assignment {
        Some(message) => {
            send_json(socket, message).await?;
            Ok(true)
        }
        None => Ok(false),
    }
}

async fn send_vendo_options(socket: &mut WebSocket, session_id: &str) -> Result<(), ()> {
    let available = list_available_vendos()
        .map_err(|error| {
            eprintln!("Failed to list available vendos: {}", error);
        })
        .map_err(|_| ())?;

    match plan_vendo_discovery(available) {
        VendoDiscoveryPlan::NoneAvailable => {
            send_json(
                socket,
                json!({
                    "type": "VENDO_OPTIONS",
                    "available": [],
                }),
            )
            .await
        }
        VendoDiscoveryPlan::AutoAssign(vendo) => {
            match reserve_vendo_for_customer_session(&vendo.vendo_id, session_id) {
                Ok(reservation) => {
                    send_json(
                        socket,
                        json!({
                            "type": "VENDO_ASSIGNED",
                            "vendo_id": reservation.vendo_id,
                            "vendo_name": vendo.name,
                        }),
                    )
                    .await
                }
                Err(error) => {
                    send_json(
                        socket,
                        json!({
                            "type": "VENDO_ASSIGNMENT_FAILED",
                            "reason": error,
                        }),
                    )
                    .await
                }
            }
        }
        VendoDiscoveryPlan::Choose(available) => {
            let choices: Vec<Value> = available
                .iter()
                .map(|vendo| {
                    json!({
                        "vendo_id": vendo.vendo_id,
                        "name": vendo.name,
                    })
                })
                .collect();

            send_json(
                socket,
                json!({
                    "type": "VENDO_OPTIONS",
                    "prompt": "Want to choose another vendo?",
                    "available": choices,
                }),
            )
            .await
        }
    }
}

pub async fn customer_ws_handler(ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(handle_customer_socket)
}

async fn handle_customer_socket(mut socket: WebSocket) {
    // The browser token is a bearer credential issued by /api/init.
    // MAC addresses are deliberately not used as customer identity.
    let message_text = match receive_text(&mut socket).await {
        Ok(text) => text,
        Err(()) => {
            close_socket(&mut socket).await;
            return;
        }
    };

    let message: CustomerMessage = match serde_json::from_str(&message_text) {
        Ok(message) => message,
        Err(_) => {
            close_socket(&mut socket).await;
            return;
        }
    };

    if message.msg_type != "ACK" {
        close_socket(&mut socket).await;
        return;
    }

    let browser_token = match message.value.as_ref().and_then(Value::as_str) {
        Some(token) if valid_browser_token(token) => token,
        _ => {
            close_socket(&mut socket).await;
            return;
        }
    };

    let session_id = match find_session_by_browser_token(browser_token) {
        Ok(Some(session_id)) => session_id,
        Ok(None) | Err(_) => {
            close_socket(&mut socket).await;
            return;
        }
    };

    match get_session(&session_id) {
        Ok(Some(_)) => {}
        _ => {
            close_socket(&mut socket).await;
            return;
        }
    }

    // Register the browser notification channel before restoring or creating
    // a reservation. A payment can arrive immediately after reservation, and
    // its notification must already have a live destination.
    let (customer_tx, mut customer_rx) = tokio::sync::mpsc::unbounded_channel();
    let (connection_id, first_connection) =
        crate::routes::ws::state::register_customer_connection(&session_id, customer_tx);
    if first_connection {
        if let Err(error) = set_session_wifi_connected(&session_id, true) {
            eprintln!("Failed to persist customer connect state: {}", error);
        }
    }

    if send_json(
        &mut socket,
        json!({
            "type": "CUSTOMER_AUTH_OK",
            "status": "ok",
        }),
    )
    .await
    .is_err()
    {
        unregister_customer_and_update_connectivity(&session_id, connection_id);
        return;
    }

    // Restore this session's existing reservation before discovering new
    // vendos. This prevents a browser reconnect from getting locked out by
    // its own still-active reservation.
    match restore_existing_vendo_reservation(&mut socket, &session_id).await {
        Ok(true) => {}
        Ok(false) => {
            // One eligible vendo is reserved automatically. Multiple eligible
            // vendos are offered for explicit selection. An empty list stays silent.
            if send_vendo_options(&mut socket, &session_id).await.is_err() {
                unregister_customer_and_update_connectivity(&session_id, connection_id);
                return;
            }
        }
        Err(()) => {
            unregister_customer_and_update_connectivity(&session_id, connection_id);
            return;
        }
    }

    loop {
        tokio::select! {
            incoming = socket.recv() => match incoming {
            Some(Ok(Message::Ping(payload))) => {
                if socket.send(Message::Pong(payload)).await.is_err() {
                    break;
                }
            }
            Some(Ok(Message::Pong(_))) => {}
            Some(Ok(Message::Text(text))) => {
                if text.len() > MAX_MESSAGE_BYTES {
                    close_socket(&mut socket).await;
                    break;
                }

                match serde_json::from_str::<CustomerMessage>(text.as_str()) {
                    Ok(message) if message.msg_type == "ping" => {
                        if send_json(&mut socket, json!({ "type": "pong" })).await.is_err() {
                            break;
                        }
                    }
                    // Successful payments keep the reservation so the customer
                    // can continue inserting coins into the same vendo. A repeated
                    // request restores that assignment instead of reserving another.
                    Ok(message) if message.msg_type == "REQUEST_VENDO" => {
                        match restore_existing_vendo_reservation(&mut socket, &session_id).await {
                            Ok(true) => {}
                            Ok(false) => {
                                if send_vendo_options(&mut socket, &session_id).await.is_err() {
                                    break;
                                }
                            }
                            Err(()) => break,
                        }
                    }
                    Ok(message) if message.msg_type == "SELECT_VENDO" => {
                        let vendo_id = match message.vendo_id {
                            Some(id) if !id.trim().is_empty()
                                && id.len() <= 128
                                && !id.chars().any(char::is_control) => id,
                            _ => {
                                if send_json(&mut socket, json!({
                                    "type": "VENDO_ASSIGNMENT_FAILED",
                                    "reason": "Invalid vendo selection",
                                })).await.is_err() {
                                    break;
                                }
                                continue;
                            }
                        };

                        match reserve_vendo_for_customer_session(&vendo_id, &session_id) {
                            Ok(reservation) => {
                                let vendo_name = match get_vendo(&reservation.vendo_id) {
                                    Ok(Some(vendo)) => vendo.name,
                                    Ok(None) => String::new(),
                                    Err(error) => {
                                        eprintln!("Failed to load selected vendo name: {}", error);
                                        String::new()
                                    }
                                };

                                if send_json(&mut socket, json!({
                                    "type": "VENDO_ASSIGNED",
                                    "vendo_id": reservation.vendo_id,
                                    "vendo_name": vendo_name,
                                })).await.is_err() {
                                    break;
                                }
                            }
                            Err(error) => {
                                if send_json(&mut socket, json!({
                                    "type": "VENDO_ASSIGNMENT_FAILED",
                                    "reason": error,
                                })).await.is_err() {
                                    break;
                                }
                                // Refresh the list if a choice lost a race.
                                if send_vendo_options(&mut socket, &session_id).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Ok(message) if message.msg_type == "RELEASE_VENDO" => {
                        match mark_vendo_reservation_closing_for_session(&session_id) {
                            Ok(_) => {
                                if send_json(&mut socket, json!({
                                    "type": "VENDO_RELEASED",
                                })).await.is_err() {
                                    break;
                                }
                            }
                            Err(error) => {
                                if send_json(&mut socket, json!({
                                    "type": "VENDO_ASSIGNMENT_FAILED",
                                    "reason": error,
                                })).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Ok(message) if message.msg_type == "DONE" => {
                        let _ = mark_vendo_reservation_closing_for_session(&session_id);
                        let _ = socket.send(Message::Close(None)).await;
                        break;
                    }
                    _ => {
                        close_socket(&mut socket).await;
                        break;
                    }
                }
            }
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
            Some(Ok(_)) => {
                close_socket(&mut socket).await;
                break;
            },
            },
            notification = customer_rx.recv() => {
                match notification {
                    Some(value) => {
                        if send_json(&mut socket, value).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
    }

    unregister_customer_and_update_connectivity(&session_id, connection_id);
}

#[cfg(test)]
mod tests {
    use super::{
        VendoDiscoveryPlan, existing_vendo_assignment, plan_vendo_discovery, valid_browser_token,
    };
    use crate::utils::db::Vendo;

    fn test_vendo(id: &str) -> Vendo {
        Vendo {
            vendo_id: id.to_string(),
            name: format!("Vendo {id}"),
            enabled: true,
            created_at: 1,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn customer_websocket_disconnect_and_reconnect_persist_wifi_state() {
        use crate::utils::db::{
            Session, create_session, current_timestamp, generate_browser_token, generate_secure_id,
            get_session, init_test_db_once,
        };
        use axum::routing::get;
        use std::sync::mpsc;
        use std::thread;
        use tokio::net::TcpListener;
        use tokio::time::{Duration, sleep};
        use tungstenite::Message;

        fn start_client(
            url: String,
            token: String,
        ) -> (
            mpsc::Receiver<Result<(), String>>,
            mpsc::Sender<()>,
            thread::JoinHandle<()>,
        ) {
            let (ready_tx, ready_rx) = mpsc::channel();
            let (close_tx, close_rx) = mpsc::channel();

            let handle = thread::spawn(move || {
                let (mut socket, _) = match tungstenite::connect(url.as_str()) {
                    Ok(connection) => connection,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error.to_string()));
                        return;
                    }
                };

                let ack = serde_json::json!({
                    "type": "ACK",
                    "value": token,
                });
                if let Err(error) = socket.send(Message::Text(ack.to_string().into())) {
                    let _ = ready_tx.send(Err(error.to_string()));
                    return;
                }

                match socket.read() {
                    Ok(Message::Text(text)) if text.contains("CUSTOMER_AUTH_OK") => {
                        let _ = ready_tx.send(Ok(()));
                        let _ = close_rx.recv_timeout(Duration::from_secs(10));
                        let _ = socket.close(None);
                    }
                    Ok(other) => {
                        let _ = ready_tx.send(Err(format!(
                            "Unexpected customer WebSocket response: {other:?}"
                        )));
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error.to_string()));
                    }
                }
            });

            (ready_rx, close_tx, handle)
        }

        async fn wait_for_connectivity(session_id: &str, connected: bool) -> Session {
            for _ in 0..100 {
                if let Some(session) = get_session(session_id).unwrap() {
                    if session.wifi_connected == connected {
                        return session;
                    }
                }
                sleep(Duration::from_millis(20)).await;
            }
            panic!("Customer WebSocket connectivity did not become {connected}");
        }

        init_test_db_once();

        let session_id = generate_secure_id().unwrap();
        let browser_token = generate_browser_token().unwrap();
        let session = Session::new(
            "WebSocket Connectivity Test".to_string(),
            "127.0.0.1".to_string(),
            current_timestamp(),
        );
        create_session(
            &session_id,
            &session,
            &format!("test-mac-{session_id}"),
            &browser_token,
        )
        .unwrap();

        let app = axum::Router::new().route("/ws", get(super::customer_ws_handler));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let url = format!("ws://{address}/ws");

        // Initial browser connection must mark the persisted session online.
        let (ready_rx, close_tx, first_client) = start_client(url.clone(), browser_token.clone());
        tokio::task::spawn_blocking(move || ready_rx.recv_timeout(Duration::from_secs(5)).unwrap())
            .await
            .unwrap()
            .unwrap();
        let connected = wait_for_connectivity(&session_id, true).await;
        assert!(connected.disconnected_at.is_none());

        // Closing the last browser tab must persist the disconnect timestamp.
        close_tx.send(()).unwrap();
        first_client.join().unwrap();
        let disconnected = wait_for_connectivity(&session_id, false).await;
        assert!(disconnected.disconnected_at.is_some());

        // Reusing the same browser token must restore connectivity and clear
        // the old grace-period timestamp.
        let (ready_rx, close_tx, second_client) = start_client(url, browser_token);
        tokio::task::spawn_blocking(move || ready_rx.recv_timeout(Duration::from_secs(5)).unwrap())
            .await
            .unwrap()
            .unwrap();
        let reconnected = wait_for_connectivity(&session_id, true).await;
        assert!(reconnected.disconnected_at.is_none());

        close_tx.send(()).unwrap();
        second_client.join().unwrap();
        let _ = wait_for_connectivity(&session_id, false).await;
        server_task.abort();
    }

    #[test]
    fn customer_reconnect_restores_its_existing_vendo_reservation() {
        use crate::utils::db::{
            create_session, init_test_db_once, register_vendo, reserve_vendo_for_customer_session,
        };

        init_test_db_once();

        let (vendo, _credential) = register_vendo("Reconnect Test Vendo").unwrap();
        let _generation = crate::routes::ws::state::register_vendo_connection(&vendo.vendo_id);

        let session_id = format!("reconnect-session-{}", vendo.vendo_id);
        let session = crate::utils::db::Session::new(
            "Reconnect Test Customer".to_string(),
            "10.0.0.250".to_string(),
            crate::utils::db::current_timestamp(),
        );
        create_session(
            &session_id,
            &session,
            &format!("mac-{}", vendo.vendo_id),
            &format!("token-{}", vendo.vendo_id),
        )
        .unwrap();

        let reservation = reserve_vendo_for_customer_session(&vendo.vendo_id, &session_id).unwrap();

        let assignment = existing_vendo_assignment(&session_id)
            .unwrap()
            .expect("Reconnect should restore the existing reservation");

        assert_eq!(assignment["type"], "VENDO_ASSIGNED");
        assert_eq!(assignment["vendo_id"], reservation.vendo_id);
        assert_eq!(assignment["vendo_name"], vendo.name);

        assert!(crate::routes::ws::state::unregister_vendo_connection(
            &vendo.vendo_id,
            _generation,
        ));
    }

    #[test]
    fn customer_reconnect_restores_reservation_when_vendo_is_offline() {
        use crate::utils::db::{
            create_session, init_test_db_once, register_vendo, reserve_vendo_for_customer_session,
        };

        init_test_db_once();

        let (vendo, _credential) = register_vendo("Offline Reconnect Test Vendo").unwrap();
        let generation = crate::routes::ws::state::register_vendo_connection(&vendo.vendo_id);

        let session_id = format!("offline-reconnect-session-{}", vendo.vendo_id);
        let session = crate::utils::db::Session::new(
            "Offline Reconnect Test Customer".to_string(),
            "10.0.0.249".to_string(),
            crate::utils::db::current_timestamp(),
        );
        create_session(
            &session_id,
            &session,
            &format!("mac-{}", vendo.vendo_id),
            &format!("token-{}", vendo.vendo_id),
        )
        .unwrap();

        let reservation = reserve_vendo_for_customer_session(&vendo.vendo_id, &session_id).unwrap();

        assert!(crate::routes::ws::state::unregister_vendo_connection(
            &vendo.vendo_id,
            generation,
        ));
        assert!(!crate::routes::ws::state::is_vendo_online(&vendo.vendo_id));

        let assignment = existing_vendo_assignment(&session_id)
            .unwrap()
            .expect("Reconnect should preserve the reservation while the vendo is offline");

        assert_eq!(assignment["type"], "VENDO_ASSIGNED");
        assert_eq!(assignment["vendo_id"], reservation.vendo_id);
        assert_eq!(assignment["vendo_name"], vendo.name);
    }

    #[test]
    fn browser_token_validation_requires_64_hex_characters() {
        assert!(valid_browser_token(&"a".repeat(64)));
        assert!(!valid_browser_token(&"a".repeat(63)));
        assert!(!valid_browser_token(&format!("{}z", "a".repeat(63))));
    }

    #[test]
    fn customer_vendo_discovery_silently_handles_no_available_vendos() {
        assert!(matches!(
            plan_vendo_discovery(Vec::new()),
            VendoDiscoveryPlan::NoneAvailable
        ));
    }

    #[test]
    fn customer_vendo_discovery_auto_assigns_the_only_available_vendo() {
        match plan_vendo_discovery(vec![test_vendo("vendo-one")]) {
            VendoDiscoveryPlan::AutoAssign(vendo) => {
                assert_eq!(vendo.vendo_id, "vendo-one");
                assert_eq!(vendo.name, "Vendo vendo-one");
            }
            _ => panic!("One available vendo must be auto-assigned"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn stress_test_100_concurrent_customer_websocket_connections() {
        use crate::utils::db::{
            Session, create_session, current_timestamp, generate_browser_token, generate_secure_id,
            init_test_db_once,
        };
        use axum::routing::get;
        use std::sync::{Arc, Barrier, mpsc};
        use std::thread;
        use tokio::net::TcpListener;
        use tungstenite::Message;

        init_test_db_once();

        const CUSTOMER_COUNT: usize = 100;
        let mut credentials = Vec::with_capacity(CUSTOMER_COUNT);

        for index in 0..CUSTOMER_COUNT {
            let session_id = generate_secure_id().unwrap();
            let token = generate_browser_token().unwrap();
            let mac = format!("02:00:00:00:{:02x}:{:02x}", index / 256, index % 256);
            let session = Session::new(
                format!("Load Test Customer {index}"),
                "127.0.0.1".to_string(),
                current_timestamp(),
            );

            create_session(&session_id, &session, &mac, &token).unwrap();
            credentials.push(token);
        }

        let app = axum::Router::new().route("/ws", get(super::customer_ws_handler));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let barrier = Arc::new(Barrier::new(CUSTOMER_COUNT + 1));
        let (result_tx, result_rx) = mpsc::channel();

        let handles: Vec<_> = credentials
            .into_iter()
            .enumerate()
            .map(|(index, token)| {
                let barrier = Arc::clone(&barrier);
                let result_tx = result_tx.clone();
                let url = format!("ws://{address}/ws");

                thread::spawn(move || {
                    let result = (|| -> Result<(), String> {
                        let (mut socket, _) =
                            tungstenite::connect(url.as_str()).map_err(|e| e.to_string())?;
                        let ack = serde_json::json!({
                            "type": "ACK",
                            "value": token,
                        });
                        socket
                            .send(Message::Text(ack.to_string().into()))
                            .map_err(|e| e.to_string())?;

                        let response = socket.read().map_err(|e| e.to_string())?;
                        match response {
                            Message::Text(text) if text.contains("CUSTOMER_AUTH_OK") => Ok(()),
                            other => Err(format!(
                                "Customer {index} received unexpected response: {other:?}"
                            )),
                        }
                    })();

                    let _ = result_tx.send((index, result));
                    // Keep successful connections open until all clients have
                    // completed authentication, proving concurrency rather
                    // than merely sequential connection success.
                    barrier.wait();
                })
            })
            .collect();

        drop(result_tx);

        let mut failures = Vec::new();
        for _ in 0..CUSTOMER_COUNT {
            match result_rx.recv_timeout(std::time::Duration::from_secs(30)) {
                Ok((index, Ok(()))) => {}
                Ok((index, Err(error))) => failures.push(format!("Customer {index}: {error}")),
                Err(error) => {
                    failures.push(format!("Timed out waiting for customer result: {error}"))
                }
            }
        }

        barrier.wait();

        for handle in handles {
            if handle.join().is_err() {
                failures.push("A customer client thread panicked".to_string());
            }
        }

        server_task.abort();

        assert!(
            failures.is_empty(),
            "100 concurrent customer WebSocket connections failed: {}",
            failures.join("; ")
        );
    }

    #[test]
    fn customer_vendo_discovery_offers_a_choice_when_multiple_are_available() {
        match plan_vendo_discovery(vec![test_vendo("vendo-one"), test_vendo("vendo-two")]) {
            VendoDiscoveryPlan::Choose(vendos) => {
                assert_eq!(vendos.len(), 2);
                assert_eq!(vendos[0].vendo_id, "vendo-one");
                assert_eq!(vendos[1].vendo_id, "vendo-two");
            }
            _ => panic!("Multiple available vendos must be offered for selection"),
        }
    }
}
