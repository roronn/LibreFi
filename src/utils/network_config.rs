use crate::utils::db::{CONFIG_TABLE, get_db};
use redb::ReadableDatabase;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::sync::{OnceLock, RwLock};

static ACTIVE_NETWORK_CONFIG: OnceLock<RwLock<NetworkConfig>> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetworkConfig {
    pub lan_iface: String,
    pub portal_ip: String,
    #[serde(default = "default_lan_netmask")]
    pub lan_netmask: String,
    #[serde(default = "default_management_ip")]
    pub management_ip: String,
    #[serde(default = "default_management_netmask")]
    pub management_netmask: String,
    pub portal_dns_port: u16,
    #[serde(default = "default_upstream_dns")]
    pub upstream_dns: Vec<String>,
}

fn default_lan_netmask() -> String {
    "255.255.255.0".to_string()
}

fn default_management_ip() -> String {
    "192.168.1.1".to_string()
}

fn default_management_netmask() -> String {
    "255.255.255.0".to_string()
}

fn default_upstream_dns() -> Vec<String> {
    vec!["1.1.1.1".to_string(), "8.8.8.8".to_string()]
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            lan_iface: "br-lan".to_string(),
            portal_ip: "10.0.0.1".to_string(),
            lan_netmask: default_lan_netmask(),
            management_ip: default_management_ip(),
            management_netmask: default_management_netmask(),
            portal_dns_port: 5353,
            upstream_dns: default_upstream_dns(),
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

    let ip: Ipv4Addr = config
        .portal_ip
        .parse()
        .map_err(|_| "Portal IP must be a valid IPv4 address".to_string())?;

    let mask: Ipv4Addr = config
        .lan_netmask
        .parse()
        .map_err(|_| "LAN subnet mask must be a valid IPv4 netmask".to_string())?;
    let mask_bits = u32::from(mask);
    let inverted_mask = !mask_bits;
    if mask_bits == 0 || (inverted_mask & inverted_mask.wrapping_add(1)) != 0 {
        return Err("LAN subnet mask must be contiguous".to_string());
    }

    let ip_bits = u32::from(ip);
    let network = ip_bits & mask_bits;
    let broadcast = network | inverted_mask;
    if ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || ip_bits == network
        || ip_bits == broadcast
    {
        return Err(
            "Portal IP must be a usable host address within the configured LAN subnet".to_string(),
        );
    }

    let management_ip: Ipv4Addr = config
        .management_ip
        .parse()
        .map_err(|_| "Management IP must be a valid IPv4 address".to_string())?;
    let management_mask: Ipv4Addr = config
        .management_netmask
        .parse()
        .map_err(|_| "Management subnet mask must be a valid IPv4 netmask".to_string())?;
    let management_mask_bits = u32::from(management_mask);
    let management_inverted_mask = !management_mask_bits;
    if management_mask_bits == 0
        || (management_inverted_mask & management_inverted_mask.wrapping_add(1)) != 0
    {
        return Err("Management subnet mask must be contiguous".to_string());
    }
    let management_ip_bits = u32::from(management_ip);
    let management_network = management_ip_bits & management_mask_bits;
    let management_broadcast = management_network | management_inverted_mask;
    if management_ip.is_unspecified()
        || management_ip.is_loopback()
        || management_ip.is_multicast()
        || management_ip_bits == management_network
        || management_ip_bits == management_broadcast
    {
        return Err(
            "Management IP must be a usable host address within the configured management subnet"
                .to_string(),
        );
    }
    if config.portal_dns_port == 0 {
        return Err("Portal DNS port must be between 1 and 65535".to_string());
    }

    if config.upstream_dns.is_empty() || config.upstream_dns.len() > 4 {
        return Err("Configure between 1 and 4 upstream DNS IPv4 addresses".to_string());
    }
    for server in &config.upstream_dns {
        let address: Ipv4Addr = server
            .parse()
            .map_err(|_| format!("Invalid upstream DNS IPv4 address: {server}"))?;
        if address.is_unspecified()
            || address.is_loopback()
            || address.is_multicast()
            || address == Ipv4Addr::BROADCAST
        {
            return Err(format!("Upstream DNS address is not usable: {server}"));
        }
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
            eprintln!(
                "[WARN] Stored network configuration is invalid; using existing LibreFi defaults"
            );
            NetworkConfig::default()
        }
    }
}

// Retain the last successfully detected OpenWrt values for captive-portal request handling.
// Admin Installation Network is read-only; network changes are made in OpenWrt and refreshed.
pub fn initialize_network_config() -> NetworkConfig {
    let config = load_network_config();
    let active = ACTIVE_NETWORK_CONFIG.get_or_init(|| RwLock::new(config.clone()));
    if let Ok(mut current) = active.write() {
        *current = config.clone();
    }
    config
}

pub fn set_active_network_config(config: NetworkConfig) {
    let active = ACTIVE_NETWORK_CONFIG.get_or_init(|| RwLock::new(config.clone()));
    if let Ok(mut current) = active.write() {
        *current = config;
    }
}

pub fn active_network_config() -> NetworkConfig {
    ACTIVE_NETWORK_CONFIG
        .get()
        .and_then(|config| config.read().ok().map(|value| value.clone()))
        .unwrap_or_else(load_network_config)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetworkApplyStatus {
    pub status: String,
    pub message: String,
    pub updated_at: u64,
}

pub fn load_network_apply_status() -> Option<NetworkApplyStatus> {
    let db = get_db();
    let read_txn = db.begin_read().ok()?;
    let table = read_txn.open_table(CONFIG_TABLE).ok()?;
    let value = table.get("network_apply_status").ok()??;
    serde_json::from_str(value.value()).ok()
}

pub fn save_network_apply_status(status: &NetworkApplyStatus) -> Result<(), String> {
    let json = serde_json::to_string(status).map_err(|error| error.to_string())?;
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    {
        let mut table = write_txn
            .open_table(CONFIG_TABLE)
            .map_err(|error| error.to_string())?;
        table
            .insert("network_apply_status", json.as_str())
            .map_err(|error| error.to_string())?;
    }
    write_txn.commit().map_err(|error| error.to_string())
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

        config = NetworkConfig::default();
        config.lan_netmask = "255.0.255.0".to_string();
        assert!(validate_network_config(&config).is_err());

        config = NetworkConfig::default();
        config.upstream_dns = vec!["not-an-ip".to_string()];
        assert!(validate_network_config(&config).is_err());
    }

    #[test]
    fn legacy_network_configuration_uses_new_field_defaults() {
        let legacy = r#"{"lan_iface":"br-lan","portal_ip":"10.0.0.1","portal_dns_port":5353,"wan_iface":""}"#;
        let config: NetworkConfig =
            serde_json::from_str(legacy).expect("legacy config should deserialize");
        assert_eq!(config.lan_netmask, "255.255.255.0");
        assert_eq!(
            config.upstream_dns,
            vec!["1.1.1.1".to_string(), "8.8.8.8".to_string()]
        );
        assert!(validate_network_config(&config).is_ok());
    }

    #[test]
    fn network_configuration_supports_non_slash_24_lan_subnets() {
        let mut config = NetworkConfig::default();
        config.portal_ip = "10.20.30.1".to_string();
        config.lan_netmask = "255.255.0.0".to_string();
        assert!(validate_network_config(&config).is_ok());

        config.portal_ip = "10.20.0.0".to_string();
        assert!(validate_network_config(&config).is_err());
    }

    #[test]
    fn network_configuration_validates_management_subnet() {
        let mut config = NetworkConfig::default();
        assert!(validate_network_config(&config).is_ok());

        config.management_netmask = "255.0.255.0".to_string();
        assert!(validate_network_config(&config).is_err());

        config.management_netmask = "255.255.255.0".to_string();
        config.management_ip = "192.168.1.0".to_string();
        assert!(validate_network_config(&config).is_err());
    }
    #[test]
    fn network_configuration_rejects_zero_dns_port() {
        let mut config = NetworkConfig::default();
        config.portal_dns_port = 0;
        assert!(validate_network_config(&config).is_err());
    }
}
