use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    response::IntoResponse,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{Duration, timeout};

use crate::utils::db::{find_session_by_browser_token, get_session, set_session_wifi_connected};

const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_MESSAGE_BYTES: usize = 2048;

#[derive(Deserialize)]
struct SessionMessage {
    #[serde(rename = "type")]
    msg_type: String,
    value: Option<Value>,
}

fn valid_browser_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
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

pub async fn customer_session_ws_handler(ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(handle_customer_session_socket)
}

async fn handle_customer_session_socket(mut socket: WebSocket) {
    // This dedicated socket tracks the customer's Wi-Fi session lifetime.
    // It intentionally does not discover or reserve a coin vendo.
    let message_text = match timeout(AUTH_TIMEOUT, socket.recv()).await {
        Ok(Some(Ok(Message::Text(text)))) if text.len() <= MAX_MESSAGE_BYTES => text.to_string(),
        _ => {
            close_socket(&mut socket).await;
            return;
        }
    };

    let message: SessionMessage = match serde_json::from_str::<SessionMessage>(&message_text) {
        Ok(message) if message.msg_type == "ACK" => message,
        _ => {
            close_socket(&mut socket).await;
            return;
        }
    };

    let browser_token = match message.value.as_ref().and_then(Value::as_str) {
        Some(token) if valid_browser_token(token) => token,
        _ => {
            close_socket(&mut socket).await;
            return;
        }
    };

    let session_id = match find_session_by_browser_token(browser_token) {
        Ok(Some(session_id)) => session_id,
        _ => {
            close_socket(&mut socket).await;
            return;
        }
    };

    if !matches!(get_session(&session_id), Ok(Some(_))) {
        close_socket(&mut socket).await;
        return;
    }

    // The shared customer-connection registry ensures that closing this
    // socket only marks Wi-Fi disconnected when the last browser socket ends.
    let (customer_tx, mut customer_rx) = tokio::sync::mpsc::unbounded_channel();
    let (connection_id, first_connection) =
        crate::routes::ws::state::register_customer_connection(&session_id, customer_tx);

    if first_connection {
        if let Err(error) = set_session_wifi_connected(&session_id, true) {
            eprintln!(
                "Failed to persist customer session connect state: {}",
                error
            );
            let _ = crate::routes::ws::state::unregister_customer_connection(
                &session_id,
                connection_id,
            );
            close_socket(&mut socket).await;
            return;
        }
    }

    if send_json(
        &mut socket,
        json!({
            "type": "CUSTOMER_SESSION_AUTH_OK",
            "status": "ok",
        }),
    )
    .await
    .is_err()
    {
        if crate::routes::ws::state::unregister_customer_connection(&session_id, connection_id) {
            let _ = set_session_wifi_connected(&session_id, false);
        }
        return;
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

                    match serde_json::from_str::<SessionMessage>(text.as_str()) {
                        Ok(message) if message.msg_type == "ping" => {
                            if send_json(&mut socket, json!({ "type": "pong" })).await.is_err() {
                                break;
                            }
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
                }
            },
            notification = customer_rx.recv() => {
                // Payment notifications are delivered to the coin-insertion
                // socket; this tracking socket only maintains connectivity.
                if notification.is_none() {
                    break;
                }
            }
        }
    }

    if crate::routes::ws::state::unregister_customer_connection(&session_id, connection_id) {
        if let Err(error) = set_session_wifi_connected(&session_id, false) {
            eprintln!(
                "Failed to persist customer session disconnect state: {}",
                error
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};
    use std::{sync::mpsc, thread};
    use tokio::{
        net::TcpListener,
        time::{Duration, sleep},
    };
    use tungstenite::Message as ClientMessage;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn session_tracking_socket_keeps_wifi_connected_without_reserving_a_vendo() {
        use crate::utils::db::{
            Session, create_session, current_timestamp, generate_browser_token, generate_secure_id,
            get_session, init_test_db_once,
        };

        init_test_db_once();

        let session_id = generate_secure_id().unwrap();
        let browser_token = generate_browser_token().unwrap();
        let session = Session::new(
            "Session tracking test".to_string(),
            "127.0.0.1".to_string(),
            current_timestamp(),
        );
        create_session(
            &session_id,
            &session,
            &format!("session-track-{session_id}"),
            &browser_token,
        )
        .unwrap();

        let app = Router::new().route("/ws/session", get(customer_session_ws_handler));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let url = format!("ws://{address}/ws/session");
        let token = browser_token.clone();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (close_tx, close_rx) = mpsc::channel();
        let client = thread::spawn(move || {
            let (mut socket, _) = match tungstenite::connect(url.as_str()) {
                Ok(value) => value,
                Err(error) => {
                    let _ = ready_tx.send(Err(error.to_string()));
                    return;
                }
            };
            let ack = serde_json::json!({"type":"ACK","value":token});
            if let Err(error) = socket.send(ClientMessage::Text(ack.to_string().into())) {
                let _ = ready_tx.send(Err(error.to_string()));
                return;
            }
            match socket.read() {
                Ok(ClientMessage::Text(text)) if text.contains("CUSTOMER_SESSION_AUTH_OK") => {
                    let _ = ready_tx.send(Ok(()));
                    let _ = close_rx.recv_timeout(Duration::from_secs(5));
                    let _ = socket.close(None);
                }
                other => {
                    let _ = ready_tx.send(Err(format!("Unexpected response: {other:?}")));
                }
            }
        });

        tokio::task::spawn_blocking(move || ready_rx.recv_timeout(Duration::from_secs(5)).unwrap())
            .await
            .unwrap()
            .unwrap();

        for _ in 0..100 {
            if get_session(&session_id).unwrap().unwrap().wifi_connected {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
        assert!(get_session(&session_id).unwrap().unwrap().wifi_connected);
        assert!(
            crate::utils::db::get_vendo_reservation_for_session(&session_id)
                .unwrap()
                .is_none()
        );

        close_tx.send(()).unwrap();
        client.join().unwrap();

        for _ in 0..100 {
            if !get_session(&session_id).unwrap().unwrap().wifi_connected {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
        assert!(!get_session(&session_id).unwrap().unwrap().wifi_connected);
        server_task.abort();
    }
}
