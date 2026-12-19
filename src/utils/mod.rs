pub mod cmds;
pub mod core_vlan;
pub mod crypto;
pub mod customer_cleanup;
pub mod customer_identity;
pub mod db;
pub mod get_mac_from_ip;
pub mod multi_wan;
pub mod mwan3_apply;
pub mod mwan3_config;
pub mod mwan3_runtime;
pub mod network_config;
pub mod sales_retention;
pub mod setup_captive_portal;
pub mod switch_monitor;
pub mod system_logs;
pub mod usb_backup;
pub mod vendo_network;
pub mod wifi_monitor;

#[macro_export]
macro_rules! debug_println {
    ($($arg:tt)*) => {{
        if std::env::var("LIBREFI_DEBUG").as_deref() == Ok("true") {
            std::println!($($arg)*);
        }
    }};
}

#[macro_export]
macro_rules! debug_eprintln {
    ($($arg:tt)*) => {{
        if std::env::var("LIBREFI_DEBUG").as_deref() == Ok("true") {
            std::eprintln!($($arg)*);
        }
    }};
}
