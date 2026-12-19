use super::auth::parse_admin_payload;
use crate::{
    network::server::{Request, Response, Server},
    utils::system_logs::{SystemLogEntry, list_logs, prune_expired},
};
use serde::Deserialize;
#[derive(Deserialize)]
struct LogsQuery {
    #[serde(default)]
    severity: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    search: Option<String>,
    #[serde(default)]
    start: Option<u64>,
    #[serde(default)]
    end: Option<u64>,
    #[serde(default)]
    before: Option<u64>,
    #[serde(default)]
    limit: Option<usize>,
}
#[derive(serde::Serialize)]
struct LogsReport {
    ok: bool,
    retention_days: u64,
    entries: Vec<SystemLogEntry>,
}
fn handle_logs(req: &Request, res: &mut Response) {
    let payload = match parse_admin_payload(req) {
        Ok(v) => v,
        Err((s, b)) => {
            res.status = s;
            res.body = b;
            res.content_type = "application/json".into();
            return;
        }
    };
    let q: LogsQuery = match serde_json::from_str(&payload) {
        Ok(v) => v,
        Err(_) => {
            res.status = 400;
            res.body = br#"{"error":"Invalid system logs query"}"#.to_vec();
            res.content_type = "application/json".into();
            return;
        }
    };
    let _ = prune_expired();
    match list_logs(
        q.severity.as_deref(),
        q.category.as_deref(),
        q.search.as_deref().filter(|s| !s.trim().is_empty()),
        q.start,
        q.end,
        q.before,
        q.limit.unwrap_or(100),
    ) {
        Ok(entries) => {
            res.status = 200;
            res.body = serde_json::to_vec(&LogsReport {
                ok: true,
                retention_days: 120,
                entries,
            })
            .unwrap_or_else(|_| br#"{"ok":false}"#.to_vec());
        }
        Err(_) => {
            res.status = 500;
            res.body = br#"{"error":"Unable to read system logs"}"#.to_vec();
        }
    }
    res.content_type = "application/json".into();
    res.headers
        .insert("Cache-Control".into(), "no-store".into());
}
pub fn handle_system_logs(server: &mut Server) {
    server.get("/api/admin/system-logs", |req, res| handle_logs(req, res));
}
