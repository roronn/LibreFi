mod network;
mod routes;
mod utils;

use network::server::Server;
use routes::index::index;

#[cfg(debug_assertions)]
use routes::debug::debug;

use crate::routes::{
    admin::admin, coin::coin, customer_identity::customer_identity, init::init,
    play_pause::play_pause, rates::rates, redeem::redeem,
};

const PH_OFFSET_SECONDS: u64 = 8 * 60 * 60;
const SECONDS_PER_DAY: u64 = 24 * 60 * 60;
const TUESDAY: u64 = 2; // Sunday = 0

fn start_weekly_cleanup_scheduler() {
    std::thread::spawn(|| {
        loop {
            let now = utils::db::current_timestamp();
            let local_now = now.saturating_add(PH_OFFSET_SECONDS);
            let local_day = local_now / SECONDS_PER_DAY;
            let weekday = (local_day + 4) % 7; // 1970-01-01 was Thursday.
            let seconds_today = local_now % SECONDS_PER_DAY;
            let days_until_tuesday = (TUESDAY + 7 - weekday) % 7;
            let days_until_tuesday = if days_until_tuesday == 0 {
                7
            } else {
                days_until_tuesday
            };
            let seconds_until_tuesday = days_until_tuesday
                .saturating_mul(SECONDS_PER_DAY)
                .saturating_sub(seconds_today);

            std::thread::sleep(std::time::Duration::from_secs(seconds_until_tuesday));

            if let Err(error) = utils::customer_cleanup::cleanup_stale_customer_sessions(
                utils::db::current_timestamp(),
            ) {
                eprintln!(
                    "Customer session cleanup failed; affected records were preserved: {error}"
                );
            }

            if let Err(error) = utils::sales_retention::archive_and_prune_expired_coin_transactions(
                utils::db::current_timestamp(),
            ) {
                eprintln!(
                    "Sales retention maintenance failed; detailed records were preserved: {error}"
                );
            }
        }
    });
}

fn main() {
    #[cfg(windows)]
    utils::db::init_db("librefi-test.redb");

    #[cfg(not(windows))]
    utils::db::init_db("/etc/librefi/data.redb");

    if std::env::args().any(|arg| arg == "--reset-admin-password") {
        let password = match rpassword::prompt_password("New Admin password (12-128 characters): ")
        {
            Ok(value) => value,
            Err(error) => {
                eprintln!("Unable to read password: {error}");
                std::process::exit(1);
            }
        };
        let confirmation = match rpassword::prompt_password("Confirm new Admin password: ") {
            Ok(value) => value,
            Err(error) => {
                eprintln!("Unable to read password confirmation: {error}");
                std::process::exit(1);
            }
        };
        if password != confirmation {
            eprintln!("Passwords do not match. No database changes were made.");
            std::process::exit(1);
        }
        if let Err(error) = routes::admin::auth::reset_admin_password(&password) {
            eprintln!("{error}. No database changes were made.");
            std::process::exit(1);
        }
        println!("Admin password reset successfully. All existing Admin sessions were revoked.");
        return;
    }

    #[cfg(windows)]
    let _ = utils::network_config::initialize_network_config();

    #[cfg(windows)]
    let mut server = Server::new(8080);

    #[cfg(not(windows))]
    let mut server = Server::new(80);

    #[cfg(not(windows))]
    {
        match utils::core_vlan::installation_network_config() {
            Ok(network_config) => {
                utils::network_config::set_active_network_config(network_config.clone());
                let apply_result = utils::setup_captive_portal::setup_captive_portal(
                    &network_config.lan_iface,
                    &network_config.portal_ip,
                    network_config.portal_dns_port,
                );
                let apply_status = match apply_result {
                    Ok(()) => {
                        utils::setup_captive_portal::authorize_active_users();
                        utils::network_config::NetworkApplyStatus {
                            status: "applied".to_string(),
                            message: "Live OpenWrt network settings detected. LibreFi captive-portal runtime rules loaded; OpenWrt infrastructure was not modified.".to_string(),
                            updated_at: utils::db::current_timestamp() as u64,
                        }
                    }
                    Err(error) => {
                        eprintln!(
                            "Captive-portal runtime setup failed; OpenWrt infrastructure was left unchanged: {error}"
                        );
                        utils::network_config::NetworkApplyStatus {
                            status: "failed".to_string(),
                            message: error,
                            updated_at: utils::db::current_timestamp() as u64,
                        }
                    }
                };
                if let Err(error) = utils::network_config::save_network_apply_status(&apply_status)
                {
                    eprintln!("Failed to persist network apply status: {error}");
                }
                utils::setup_captive_portal::restore_qos_settings();
            }
            Err(error) => {
                eprintln!(
                    "Live OpenWrt customer network detection failed. LibreFi will not apply stale database network settings: {error}"
                );
                let mut unavailable_config = utils::network_config::NetworkConfig::default();
                // An empty customer interface makes the Wi-Fi monitor fail closed
                // until Admin successfully refreshes live OpenWrt network settings.
                unavailable_config.lan_iface.clear();
                utils::network_config::set_active_network_config(unavailable_config);
                let status = utils::network_config::NetworkApplyStatus {
                    status: "failed".to_string(),
                    message: error,
                    updated_at: utils::db::current_timestamp() as u64,
                };
                if let Err(save_error) = utils::network_config::save_network_apply_status(&status) {
                    eprintln!("Failed to persist network apply status: {save_error}");
                }
            }
        }
    }

    crate::utils::system_logs::log_event(
        "Info",
        "Service and system",
        "LibreFi started",
        "main",
        "Success",
        "LibreFi service initialized",
        None,
    );
    let _ = crate::utils::system_logs::prune_expired();
    routes::admin::system_health::initialize();

    if let Err(error) = utils::db::mark_all_customer_sessions_disconnected() {
        eprintln!("Failed to restore customer disconnect state: {}", error);
    }

    #[cfg(not(windows))]
    if let Ok(sessions) = utils::db::list_customer_sessions() {
        for (session_id, _) in sessions {
            if let Err(error) =
                utils::customer_identity::refresh_customer_session_authorization(&session_id)
            {
                crate::debug_eprintln!(
                    "Could not restore captive-portal authorization for customer session {}: {}",
                    session_id,
                    error
                );
            }
        }
    }

    start_weekly_cleanup_scheduler();
    utils::wifi_monitor::start();
    utils::usb_backup::start_scheduler();

    #[cfg(debug_assertions)]
    if std::env::var("LIBREFI_DEBUG").unwrap_or_default() == "true" {
        debug(&mut server);
    }

    index(&mut server);
    routes::branding::handle_branding(&mut server);

    #[cfg(windows)]
    server.post("/test/add-time", |_, res| {
        use crate::utils::db::{USERS_TABLE, get_db};
        use redb::ReadableTable;

        let mac = "02:00:00:00:00:01";
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as u32;

        let db = get_db();
        let write_txn = db.begin_write().unwrap();

        {
            let mut table = write_txn.open_table(USERS_TABLE).unwrap();

            let Some(record) = table.get(mac).unwrap() else {
                res.status = 404;
                res.body = b"{\"error\":\"Test user not found\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            };

            let record_json = record.value().to_string();
            drop(record);

            let mut user: serde_json::Value = serde_json::from_str(&record_json).unwrap();

            let expires = user["expires_on"].as_u64().unwrap_or(0) as u32;

            user["expires_on"] = serde_json::json!(if expires > now {
                expires + 600
            } else {
                now + 600
            });

            user["paused"] = serde_json::json!(false);
            user["paused_on"] = serde_json::json!(0);

            let updated_json = serde_json::to_string(&user).unwrap();
            table.insert(mac, updated_json.as_str()).unwrap();
        }

        write_txn.commit().unwrap();

        res.status = 200;
        res.body = b"{\"ok\":true,\"added_seconds\":600}".to_vec();
        res.content_type = "application/json".to_string();
    });

    play_pause(&mut server);
    init(&mut server);
    customer_identity(&mut server);
    admin(&mut server);
    rates(&mut server);
    redeem(&mut server);
    coin(&mut server);
    server.run();
}
