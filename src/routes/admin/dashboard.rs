use super::auth::parse_admin_payload;
use crate::network::server::Server;
use crate::utils::db::{SALES_TABLE, USERS_TABLE, User, get_db};
use redb::{ReadableDatabase, ReadableTable};
use std::time::SystemTime;

pub fn handle_dashboard(server: &mut Server) {
    server.get("/api/admin/dashboard", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        let db = get_db();
        let mut total_coins = 0;
        let mut total_users = 0u64;
        let mut active_users = 0u64;
        let now = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as u32;

        if let Ok(read_txn) = db.begin_read() {
            if let Ok(sales_table) = read_txn.open_table(SALES_TABLE) {
                if let Ok(iter) = sales_table.iter() {
                    for result in iter {
                        if let Ok((_key, value)) = result {
                            total_coins += value.value();
                        }
                    }
                }
            }

            if let Ok(users_table) = read_txn.open_table(USERS_TABLE) {
                if let Ok(iter) = users_table.iter() {
                    for result in iter {
                        if let Ok((_key, value)) = result {
                            total_users += 1;
                            if let Ok(user) = serde_json::from_str::<User>(value.value()) {
                                if !user.paused && user.expires_on > now {
                                    active_users += 1;
                                }
                            }
                        }
                    }
                }
            }
        }

        res.status = 200;
        res.body = serde_json::json!({
            "total_coins": total_coins,
            "total_users": total_users,
            "total_active_users": active_users
        })
        .to_string()
        .into_bytes();
        res.content_type = "application/json".to_string();
    });
}
