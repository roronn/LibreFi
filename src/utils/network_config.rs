use crate::utils::db::{CONFIG_TABLE, get_db};
use redb::ReadableDatabase;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::sync::OnceLock;

static ACTIVE_NETWORK_CONFIG: OnceLock<NetworkConfig> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetworkConfig {
    pub lan_iface: String,
    pub portal_ip: String,
    pub portal_dns_port: u16,
    // Empty means detect the WAN interface automatically at startup.
    pub wan_iface: String,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            lan_iface: "br-lan".to_string(),
            portal_ip: "10.0.0.1".to_string(),
            portal_dns_port: 5353,
            wan_iface: String::new(),
        }
    }
}

fn valid_interface_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 15
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

pub fn validate_network_config(config: &NetworkConfig) -> Result<(), String> {
    if !valid_interface_name(&config.lan_iface) {
        return Err("LAN interface must be 1-15 characters using letters, numbers, dot, underscore, or hyphen".to_string());
    }

    if !config.wan_iface.is_empty() && !valid_interface_name(&config.wan_iface) {
        return Err("WAN interface must be blank for automatic detection or a valid interface name".to_string());
    }

    let ip: Ipv4Addr = config
        .portal_ip
        .parse()
        .map_err(|_| "Portal IP must be a valid IPv4 address".to_string())?;

    // The captive portal currently configures the LAN as /24, so .0 and .255
    // are the network and broadcast addresses rather than usable host addresses.
    let last_octet = ip.octets()[3];
    if ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || ip == Ipv4Addr::BROADCAST
        || last_octet == 0
        || last_octet == 255
    {
        return Err("Portal IP must be a usable host address in the configured /24 LAN".to_string());
    }

    if config.portal_dns_port == 0 {
        return Err("Portal DNS port must be between 1 and 65535".to_string());
    }

    Ok(())
}

pub fn load_network_config() -> NetworkConfig {
    let db = get_db();
    let Ok(read_txn) = db.begin_read() else {
        return NetworkConfig::default();
    };
    let Ok(table) = read_txn.open_table(CONFIG_TABLE) else {
        return NetworkConfig::default();
    };

    let Some(value) = table.get("network").ok().flatten() else {
        return NetworkConfig::default();
    };

    match serde_json::from_str::<NetworkConfig>(value.value()) {
        Ok(config) if validate_network_config(&config).is_ok() => config,
        Ok(_) | Err(_) => {
            eprintln!("[WARN] Stored network configuration is invalid; using existing LibreFi defaults");
            NetworkConfig::default()
        }
    }
}

// Capture the configuration selected at process startup. Admin edits remain pending
// until the next reboot and cannot unexpectedly change the live admin subnet.
pub fn initialize_network_config() -> NetworkConfig {
    let config = load_network_config();
    let _ = ACTIVE_NETWORK_CONFIG.set(config.clone());
    config
}

pub fn active_network_config() -> NetworkConfig {
    ACTIVE_NETWORK_CONFIG
        .get()
        .cloned()
        .unwrap_or_else(load_network_config)
}

pub fn save_network_config(config: &NetworkConfig) -> Result<(), String> {
    validate_network_config(config)?;
    let json = serde_json::to_string(config).map_err(|error| error.to_string())?;
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    {
        let mut table = write_txn
            .open_table(CONFIG_TABLE)
            .map_err(|error| error.to_string())?;
        table
            .insert("network", json.as_str())
            .map_err(|error| error.to_string())?;
    }
    write_txn.commit().map_err(|error| error.to_string())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_network_configuration_is_valid() {
        assert!(validate_network_config(&NetworkConfig::default()).is_ok());
    }

    #[test]
    fn network_configuration_rejects_invalid_interface_and_ip() {
        let mut config = NetworkConfig::default();
        config.lan_iface = "br-lan;reboot".to_string();
        assert!(validate_network_config(&config).is_err());

        config = NetworkConfig::default();
        config.portal_ip = "not-an-ip".to_string();
        assert!(validate_network_config(&config).is_err());
    }

    #[test]
    fn network_configuration_rejects_lan_network_and_broadcast_addresses() {
        let mut config = NetworkConfig::default();
        config.portal_ip = "192.168.1.0".to_string();
        assert!(validate_network_config(&config).is_err());

        config.portal_ip = "192.168.1.255".to_string();
        assert!(validate_network_config(&config).is_err());
    }

    #[test]
    fn network_configuration_rejects_zero_dns_port() {
        let mut config = NetworkConfig::default();
        config.portal_dns_port = 0;
        assert!(validate_network_config(&config).is_err());
    }
}
