use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{ConnectInfo, State},
    http::{HeaderName, HeaderValue, Request as HttpRequest, StatusCode},
    response::Response as AxumResponse,
    routing::{any, get},
};
use redb::{ReadableDatabase, ReadableTable};
use rust_embed::RustEmbed;
use std::{
    collections::HashMap,
    net::SocketAddr,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

#[derive(RustEmbed)]
#[folder = "dist"]
pub struct Asset;

pub struct Request {
    pub body: Vec<u8>,
    pub method: String,
    pub headers: HashMap<String, String>,
    pub ip: String,
    pub query: String,
}

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub content_type: String,
    pub headers: HashMap<String, String>,
}

type Handler = Arc<dyn Fn(&Request, &mut Response) + Send + Sync>;

struct RouteTable {
    get_routes: HashMap<String, Handler>,
    post_routes: HashMap<String, Handler>,
    put_routes: HashMap<String, Handler>,
    delete_routes: HashMap<String, Handler>,
}

pub struct Server {
    pub port: u16,
    get_routes: HashMap<String, Handler>,
    post_routes: HashMap<String, Handler>,
    put_routes: HashMap<String, Handler>,
    delete_routes: HashMap<String, Handler>,
}

impl Server {
    pub fn new(port: u16) -> Self {
        Server {
            port,
            get_routes: HashMap::new(),
            post_routes: HashMap::new(),
            put_routes: HashMap::new(),
            delete_routes: HashMap::new(),
        }
    }

    pub fn get<F>(&mut self, path: &str, handler: F)
    where
        F: Fn(&Request, &mut Response) + Send + Sync + 'static,
    {
        self.get_routes.insert(path.to_string(), Arc::new(handler));
    }

    pub fn post<F>(&mut self, path: &str, handler: F)
    where
        F: Fn(&Request, &mut Response) + Send + Sync + 'static,
    {
        self.post_routes.insert(path.to_string(), Arc::new(handler));
    }

    pub fn put<F>(&mut self, path: &str, handler: F)
    where
        F: Fn(&Request, &mut Response) + Send + Sync + 'static,
    {
        self.put_routes.insert(path.to_string(), Arc::new(handler));
    }

    pub fn delete<F>(&mut self, path: &str, handler: F)
    where
        F: Fn(&Request, &mut Response) + Send + Sync + 'static,
    {
        self.delete_routes
            .insert(path.to_string(), Arc::new(handler));
    }

    pub fn run(&self) {
        let port = self.port;

        let routes = Arc::new(RouteTable {
            get_routes: self.get_routes.clone(),
            post_routes: self.post_routes.clone(),
            put_routes: self.put_routes.clone(),
            delete_routes: self.delete_routes.clone(),
        });

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Failed to create Tokio runtime");

        runtime.block_on(async move {
            let address = SocketAddr::from(([0, 0, 0, 0], port));

            let listener = tokio::net::TcpListener::bind(address)
                .await
                .unwrap_or_else(|error| {
                    panic!("Failed to bind HTTP server on {}: {}", address, error)
                });

            println!("Axum server running on port {}", port);

            let app = Router::new()
                .route(
                    "/ws",
                    get(crate::routes::ws::customer_handler::customer_ws_handler),
                )
                .route(
                    "/ws/session",
                    get(crate::routes::ws::customer_session_handler::customer_session_ws_handler),
                )
                .route(
                    "/ws/vendo",
                    get(crate::routes::ws::axum_handler::axum_ws_handler),
                )
                .fallback(any(dispatch))
                .with_state(routes);

            if let Err(error) = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            {
                eprintln!("HTTP server error: {}", error);
            }
        });
    }
}

async fn dispatch(
    State(routes): State<Arc<RouteTable>>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    request: HttpRequest<Body>,
) -> AxumResponse {
    let method = request.method().clone();
    let raw_path = request.uri().path().to_string();
    let query = request.uri().query().unwrap_or("").to_string();

    let mut path = raw_path.clone();

    if path.len() > 1 && path.ends_with('/') {
        path.pop();
    }

    let ip = remote.ip().to_string();

    let headers: HashMap<String, String> = request
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_lowercase(), value.to_string()))
        })
        .collect();

    crate::debug_println!(
        "-> Received {} request for: '{}' (mapped to '{}')",
        method,
        raw_path,
        path
    );

    let body = match to_bytes(request.into_body(), 16 * 1024 * 1024).await {
        Ok(body) => body.to_vec(),
        Err(_) => {
            return simple_response(
                StatusCode::BAD_REQUEST,
                b"400 - Invalid request body".to_vec(),
            );
        }
    };

    let result = tokio::task::spawn_blocking(move || {
        handle_request(
            &routes,
            &method.to_string().to_lowercase(),
            &path,
            &query,
            &ip,
            body,
            &headers,
        )
    })
    .await;

    match result {
        Ok(response) => build_response(response),
        Err(error) => {
            eprintln!("HTTP request task failed: {}", error);
            simple_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                b"500 - Internal Server Error".to_vec(),
            )
        }
    }
}

/// Returns Some(true/false) when the client IP belongs to a current customer
/// session. None means no current session uses this IP, allowing the legacy
/// users-table check to remain available during migration.
fn active_customer_session_access_for_ip(client_ip: &str) -> Option<bool> {
    if client_ip.is_empty() || client_ip == "unknown" {
        return None;
    }

    let db = crate::utils::db::get_db();
    let read_txn = match db.begin_read() {
        Ok(txn) => txn,
        Err(_) => return Some(false),
    };
    let sessions = match read_txn.open_table(crate::utils::db::SESSIONS_TABLE) {
        Ok(table) => table,
        Err(_) => return Some(false),
    };
    let entries = match sessions.iter() {
        Ok(entries) => entries,
        Err(_) => return Some(false),
    };

    let mut customer_sessions = Vec::new();
    for entry in entries {
        let (_, value) = match entry {
            Ok(entry) => entry,
            Err(_) => return Some(false),
        };
        let session = match serde_json::from_str::<crate::utils::db::Session>(value.value()) {
            Ok(session) => session,
            Err(_) => return Some(false),
        };
        customer_sessions.push(session);
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    customer_session_access_from_sessions(customer_sessions, client_ip, now)
}

fn customer_session_access_from_sessions(
    sessions: impl IntoIterator<Item = crate::utils::db::Session>,
    client_ip: &str,
    now: u64,
) -> Option<bool> {
    let mut has_matching_ip = false;
    let mut has_active_match = false;

    for session in sessions {
        if session.ip != client_ip {
            continue;
        }
        has_matching_ip = true;

        if customer_session_is_authorized(&session, client_ip, now) {
            if has_active_match {
                // Two active sessions sharing one client IP are ambiguous.
                return Some(false);
            }
            has_active_match = true;
        }
    }

    if has_active_match {
        Some(true)
    } else if has_matching_ip {
        // A paused, disconnected, or expired session must not fall through
        // to legacy authorization for the same client IP.
        Some(false)
    } else {
        None
    }
}

fn customer_session_is_authorized(
    session: &crate::utils::db::Session,
    client_ip: &str,
    now: u64,
) -> bool {
    session.ip == client_ip
        && !session.paused
        && session.wifi_connected
        && session.remaining_at(now) > 0
}

fn handle_request(
    routes: &RouteTable,
    method: &str,
    path: &str,
    query: &str,
    ip: &str,
    body: Vec<u8>,
    headers: &HashMap<String, String>,
) -> Response {
    let req = Request {
        body,
        method: method.to_string(),
        headers: headers.clone(),
        ip: ip.to_string(),
        query: query.to_string(),
    };

    let mut res = Response {
        status: 404,
        body: b"404 - Your father Not Found".to_vec(),
        content_type: "text/plain".to_string(),
        headers: HashMap::new(),
    };

    let route = match method {
        "get" => routes.get_routes.get(path),
        "post" => routes.post_routes.get(path),
        "put" => routes.put_routes.get(path),
        "delete" => routes.delete_routes.get(path),
        _ => None,
    };

    if let Some(handler) = route {
        if catch_unwind(AssertUnwindSafe(|| handler(&req, &mut res))).is_err() {
            res.status = 500;
            res.body = b"500 - Internal Server Error".to_vec();
            res.content_type = "text/plain".to_string();
        }

        return res;
    }

    if method == "options" {
        res.status = 204;
        res.body.clear();
        return res;
    }

    if method != "get" {
        return res;
    }

    let mut safe_path = path.trim_start_matches('/').replace("..", "");

    if safe_path.is_empty() {
        safe_path = "index.html".to_string();
    }

    let supports_gzip = headers
        .get("accept-encoding")
        .map(|value| value.to_lowercase().contains("gzip"))
        .unwrap_or(false);

    let get_asset = |asset_path: &str| -> Option<(Vec<u8>, bool)> {
        if supports_gzip {
            if let Some(file) = Asset::get(&format!("{}.gz", asset_path)) {
                return Some((file.data.into_owned(), true));
            }
        }

        Asset::get(asset_path).map(|file| (file.data.into_owned(), false))
    };

    let mut contents_res = get_asset(&safe_path);

    let captive_paths = [
        "/hotspot-detect.html",
        "/generate_204",
        "/gen_204",
        "/ncsi.txt",
        "/connecttest.txt",
        "/success.txt",
        "/canonical.html",
        "/library/test/success.html",
    ];

    let is_cpd = captive_paths.iter().any(|cp_path| path.contains(cp_path));

    // Only captive-portal probes need authorization checks. Avoid scanning
    // customer sessions for ordinary frontend assets and API-independent files.
    let has_access = if is_cpd {
        // New customer sessions are keyed by browser/device identity and store
        // their current gateway IP in SESSIONS_TABLE. Check that source first;
        // the legacy users table is only a fallback for older records.
        match active_customer_session_access_for_ip(&req.ip) {
            Some(access) => access,
            None => {
                let mut legacy_access = false;

                if let Some(mac) = crate::utils::get_mac_from_ip::get_mac_from_ip(&req.ip) {
                    let db = crate::utils::db::get_db();

                    if let Ok(read_txn) = db.begin_read() {
                        if let Ok(table) = read_txn.open_table(crate::utils::db::USERS_TABLE) {
                            if let Ok(Some(record)) = table.get(mac.as_str()) {
                                if let Ok(user) =
                                    serde_json::from_str::<crate::utils::db::User>(record.value())
                                {
                                    let now = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .unwrap()
                                        .as_secs()
                                        as u32;

                                    legacy_access = user.expires_on > now && !user.paused;
                                }
                            }
                        }
                    }
                }

                legacy_access
            }
        }
    } else {
        false
    };

    let mut handled_cpd = false;

    if is_cpd && has_access {
        handled_cpd = true;

        if path.contains("hotspot-detect.html") || path.contains("success.html") {
            res.status = 200;
            res.body =
                b"<HTML><HEAD><TITLE>Success</TITLE></HEAD><BODY>Success</BODY></HTML>".to_vec();
            res.content_type = "text/html".to_string();
        } else if path.contains("success.txt") {
            res.status = 200;
            res.body = b"success\n".to_vec();
            res.content_type = "text/plain".to_string();
        } else if path.contains("connecttest.txt") {
            // Windows NCSI expects this exact body to confirm Internet access.
            res.status = 200;
            res.body = b"Microsoft Connect Test".to_vec();
            res.content_type = "text/plain".to_string();
        } else if path.contains("ncsi.txt") {
            // Preserve the legacy Windows NCSI probe response as well.
            res.status = 200;
            res.body = b"Microsoft NCSI".to_vec();
            res.content_type = "text/plain".to_string();
        } else {
            res.status = 204;
            res.body.clear();
        }
    } else if is_cpd && !has_access {
        handled_cpd = true;
        res.status = 302;
        let portal_ip = crate::utils::network_config::active_network_config().portal_ip;
        res.headers
            .insert("Location".to_string(), format!("http://{}/", portal_ip));
        res.body = b"Found".to_vec();
    } else if contents_res.is_none() {
        safe_path = "index.html".to_string();
        contents_res = get_asset(&safe_path);
    }

    if !handled_cpd {
        if let Some((contents, is_gz)) = contents_res {
            res.status = 200;
            res.body = contents;

            if safe_path.ends_with(".html") {
                res.content_type = "text/html".to_string();
            } else if safe_path.ends_with(".css") {
                res.content_type = "text/css".to_string();
            } else if safe_path.ends_with(".js") {
                res.content_type = "application/javascript".to_string();
            } else if safe_path.ends_with(".json") {
                res.content_type = "application/json".to_string();
            } else if safe_path.ends_with(".svg") {
                res.content_type = "image/svg+xml".to_string();
            } else if safe_path.ends_with(".woff2") {
                res.content_type = "font/woff2".to_string();
            }

            if is_gz {
                res.headers
                    .insert("Content-Encoding".to_string(), "gzip".to_string());
            }
        } else {
            res.status = 404;
            res.body = b"404 - index.html not found!".to_vec();
            res.content_type = "text/plain".to_string();
        }
    }

    res
}

fn build_response(response: Response) -> AxumResponse {
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);

    let mut builder = AxumResponse::builder()
        .status(status)
        .header("Content-Type", response.content_type)
        .header("Access-Control-Allow-Origin", "*")
        .header(
            "Access-Control-Allow-Methods",
            "GET, POST, PUT, DELETE, OPTIONS",
        )
        .header(
            "Access-Control-Allow-Headers",
            "Content-Type, Authorization",
        );

    for (name, value) in response.headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            builder = builder.header(name, value);
        }
    }

    builder.body(Body::from(response.body)).unwrap_or_else(|_| {
        simple_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            b"500 - Internal Server Error".to_vec(),
        )
    })
}

fn simple_response(status: StatusCode, body: Vec<u8>) -> AxumResponse {
    AxumResponse::builder()
        .status(status)
        .header("Content-Type", "text/plain")
        .body(Body::from(body))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::{
        RouteTable, customer_session_access_from_sessions, customer_session_is_authorized,
        handle_request,
    };
    use crate::utils::db::{self, Session};
    use std::collections::HashMap;
    use std::sync::Mutex;

    static SERVER_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn active_session() -> (Session, u64) {
        let now = db::current_timestamp();
        let mut session = Session::new(String::new(), "10.0.0.180".to_string(), now);
        session.remaining_seconds = 300;
        session.last_accounted_at = now;
        (session, now)
    }

    fn persist_session(ip: &str, paused: bool, wifi_connected: bool, remaining: u64) -> String {
        db::init_test_db_once();
        let id = db::generate_secure_id().expect("test session ID");
        let now = db::current_timestamp();
        let mut session = Session::new(String::new(), ip.to_string(), now);
        session.remaining_seconds = remaining;
        session.last_accounted_at = now;
        session.paused = paused;
        session.wifi_connected = wifi_connected;
        let json = serde_json::to_string(&session).expect("serialize test session");

        let txn = db::get_db().begin_write().expect("begin test DB write");
        {
            let mut table = txn
                .open_table(db::SESSIONS_TABLE)
                .expect("open sessions table");
            table
                .insert(id.as_str(), json.as_str())
                .expect("insert test session");
        }
        txn.commit().expect("commit test session");
        id
    }

    fn remove_sessions(ids: &[String]) {
        let txn = db::get_db().begin_write().expect("begin test DB cleanup");
        {
            let mut table = txn
                .open_table(db::SESSIONS_TABLE)
                .expect("open sessions table");
            for id in ids {
                table.remove(id.as_str()).expect("remove test session");
            }
        }
        txn.commit().expect("commit test cleanup");
    }

    fn probe(path: &str, ip: &str) -> super::Response {
        let routes = RouteTable {
            get_routes: HashMap::new(),
            post_routes: HashMap::new(),
            put_routes: HashMap::new(),
            delete_routes: HashMap::new(),
        };
        handle_request(&routes, "get", path, "", ip, Vec::new(), &HashMap::new())
    }

    #[test]
    fn current_connected_customer_session_is_authorized() {
        let (session, now) = active_session();
        assert!(customer_session_is_authorized(&session, "10.0.0.180", now));
    }

    #[test]
    fn customer_session_access_rejects_wrong_ip() {
        let (session, now) = active_session();
        assert!(!customer_session_is_authorized(&session, "10.0.0.181", now));
    }

    #[test]
    fn customer_session_access_rejects_paused_or_disconnected_sessions() {
        let (mut session, now) = active_session();
        session.paused = true;
        assert!(!customer_session_is_authorized(&session, "10.0.0.180", now));

        session.paused = false;
        session.wifi_connected = false;
        assert!(!customer_session_is_authorized(&session, "10.0.0.180", now));
    }

    #[test]
    fn inactive_stale_session_does_not_block_one_active_session_on_reused_ip() {
        let (active, now) = active_session();
        let mut stale = active.clone();
        stale.paused = true;

        assert_eq!(
            customer_session_access_from_sessions(vec![stale, active], "10.0.0.180", now),
            Some(true)
        );
    }

    #[test]
    fn duplicate_active_sessions_on_one_ip_fail_closed() {
        let (active, now) = active_session();
        assert_eq!(
            customer_session_access_from_sessions(vec![active.clone(), active], "10.0.0.180", now),
            Some(false)
        );
    }

    #[test]
    fn no_session_for_ip_allows_legacy_fallback() {
        let (session, now) = active_session();
        assert_eq!(
            customer_session_access_from_sessions(vec![session], "10.0.0.181", now),
            None
        );
    }

    #[test]
    fn customer_session_access_rejects_exhausted_credit() {
        let (mut session, now) = active_session();
        session.remaining_seconds = 1;
        assert!(!customer_session_is_authorized(
            &session,
            "10.0.0.180",
            now + 2
        ));
    }

    #[test]
    fn captive_probe_http_responses_match_customer_session_state() {
        let _guard = SERVER_TEST_LOCK.lock().unwrap();
        db::init_test_db_once();

        let active_ip = "198.51.100.10";
        let paused_ip = "198.51.100.11";
        let disconnected_ip = "198.51.100.12";
        let expired_ip = "198.51.100.13";
        let duplicate_ip = "198.51.100.14";
        let unauthenticated_ip = "198.51.100.15";

        let ids = vec![
            persist_session(active_ip, false, true, 300),
            persist_session(paused_ip, true, true, 300),
            persist_session(disconnected_ip, false, false, 300),
            persist_session(expired_ip, false, true, 0),
            persist_session(duplicate_ip, false, true, 300),
            persist_session(duplicate_ip, false, true, 300),
        ];

        let windows = probe("/connecttest.txt", active_ip);
        assert_eq!(windows.status, 200);
        assert_eq!(windows.body, b"Microsoft Connect Test");

        let ncsi = probe("/ncsi.txt", active_ip);
        assert_eq!(ncsi.status, 200);
        assert_eq!(ncsi.body, b"Microsoft NCSI");

        let android = probe("/generate_204", active_ip);
        assert_eq!(android.status, 204);
        assert!(android.body.is_empty());

        let apple = probe("/hotspot-detect.html", active_ip);
        assert_eq!(apple.status, 200);
        assert!(String::from_utf8_lossy(&apple.body).contains("Success"));

        let legacy_windows = probe("/success.txt", active_ip);
        assert_eq!(legacy_windows.status, 200);
        assert_eq!(legacy_windows.body, b"success\\n");

        for ip in [
            paused_ip,
            disconnected_ip,
            expired_ip,
            duplicate_ip,
            unauthenticated_ip,
        ] {
            for path in [
                "/connecttest.txt",
                "/ncsi.txt",
                "/generate_204",
                "/hotspot-detect.html",
            ] {
                let response = probe(path, ip);
                assert_eq!(response.status, 302, "expected redirect for {ip} on {path}");
                assert_eq!(response.body, b"Found");
                assert!(response.headers.contains_key("Location"));
            }
        }

        remove_sessions(&ids);
    }
}
