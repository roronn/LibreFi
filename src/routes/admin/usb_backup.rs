use crate::network::server::{Request, Response, Server};
use crate::routes::admin::auth;
use crate::utils::usb_backup;
use serde_json::{Value, json};

fn respond(res: &mut Response, status: u16, value: Value) {
    res.status = status;
    res.body =
        serde_json::to_vec(&value).unwrap_or_else(|_| b"{\"error\":\"Response error\"}".to_vec());
    res.content_type = "application/json".to_string();
}
fn authorize(req: &Request, res: &mut Response) -> bool {
    if let Err((status, body)) = auth::parse_admin_payload(req) {
        res.status = status;
        res.body = body;
        res.content_type = "application/json".to_string();
        return false;
    }
    true
}

pub fn handle_usb_backup(server: &mut Server) {
    server.get("/api/admin/usb-backup", |req, res| {
        if !authorize(req, res) { return; }
        let enabled = usb_backup::enabled();
        let status = usb_backup::status();
        if !enabled {
            respond(res, 200, json!({"enabled":false,"connected":false,"backups":[],"message":"USB backup is disabled","backup_active":false,"attempts":status.attempts,"failed":false}));
            return;
        }
        match usb_backup::list_backups() {
            Ok(backups) => respond(res, 200, json!({"enabled":true,"connected":true,"backups":backups,"message":status.message,"backup_active":status.active,"attempts":status.attempts,"failed":status.failed})),
            Err(error) => respond(res, 200, json!({"enabled":true,"connected":false,"backups":[],"message":error,"backup_active":status.active,"attempts":status.attempts,"failed":status.failed})),
        }
    });

    server.post("/api/admin/usb-backup", |req, res| {
        if !authorize(req, res) {
            return;
        }
        let payload: Value = match serde_json::from_slice(&req.body) {
            Ok(value) => value,
            Err(_) => {
                respond(res, 400, json!({"error":"Invalid JSON request"}));
                return;
            }
        };
        let Some(enabled) = payload.get("enabled").and_then(Value::as_bool) else {
            respond(
                res,
                400,
                json!({"error":"The enabled setting must be true or false"}),
            );
            return;
        };
        match usb_backup::set_enabled(enabled) {
            Ok(()) => respond(res, 200, json!({"ok":true,"enabled":enabled})),
            Err(error) => respond(res, 500, json!({"error":error})),
        }
    });

    server.post("/api/admin/usb-backup/run", |req, res| {
        if !authorize(req, res) { return; }
        match usb_backup::start_manual_backup() {
            Ok(()) => respond(res, 202, json!({"ok":true,"message":"Manual backup started. Refresh USB status to follow progress."})),
            Err(error) => respond(res, 503, json!({"error":error})),
        }
    });

    server.post("/api/admin/usb-backup/restore", |req, res| {
        if !authorize(req, res) { return; }
        let payload: Value = match serde_json::from_slice(&req.body) {
            Ok(value) => value, Err(_) => { respond(res, 400, json!({"error":"Invalid JSON request"})); return; }
        };
        if payload.get("confirm").and_then(Value::as_bool) != Some(true) {
            respond(res, 400, json!({"error":"Restore confirmation is required"})); return;
        }
        let Some(filename) = payload.get("filename").and_then(Value::as_str) else {
            respond(res, 400, json!({"error":"Select a backup file"})); return;
        };
        match usb_backup::restore_backup(filename) {
            Ok(()) => respond(res, 200, json!({"ok":true,"message":"Database restored. Restart LibreFi before normal use so runtime session state reloads; Admin may also require sign-in."})),
            Err(error) => respond(res, 503, json!({"error":error})),
        }
    });
}
