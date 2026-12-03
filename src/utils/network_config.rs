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
    #[serde(default = "default_lan_netmask")]
    pub lan_netmask: String,
    pub portal_dns_port: u16,
    #[serde(default = "default_upstream_dns")]
    pub upstream_dns: Vec<String>,
    // Empty means detect the WAN interface automatically at startup.
    pub wan_iface: String,
    #[serde(default = "default_max_dhcp_clients")]
    pub max_dhcp_clients: u32,
}

fn default_lan_netmask() -> String {
    "255.255.255.0".to_string()
}

fn default_max_dhcp_clients() -> u32 {
    150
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
            portal_dns_port: 5353,
            upstream_dns: default_upstream_dns(),
            wan_iface: String::new(),
            max_dhcp_clients: default_max_dhcp_clients(),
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
        return Err(
            "WAN interface must be blank for automatic detection or a valid interface name"
                .to_string(),
        );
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

    if !(1..=150).contains(&config.max_dhcp_clients) {
        return Err("Maximum DHCP clients must be between 1 and 150".to_string());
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

/// Calculate a DHCP pool that stays inside the configured subnet and
/// excludes the LibreFi gateway address. The pool is capped at 150 leases.
pub fn calculate_dhcp_pool(portal_ip: &str, lan_netmask: &str) -> Result<(u32, u32), String> {
    calculate_dhcp_pool_with_limit(portal_ip, lan_netmask, 150)
}

pub fn calculate_dhcp_pool_with_limit(
    portal_ip: &str,
    lan_netmask: &str,
    max_clients: u32,
) -> Result<(u32, u32), String> {
    let ip: Ipv4Addr = portal_ip
        .parse()
        .map_err(|_| "Invalid LAN gateway IPv4 address".to_string())?;
    let mask: Ipv4Addr = lan_netmask
        .parse()
        .map_err(|_| "Invalid LAN subnet mask".to_string())?;
    let mask_bits = u32::from(mask);
    let inverted_mask = !mask_bits;
    if mask_bits == 0 || (inverted_mask & inverted_mask.wrapping_add(1)) != 0 {
        return Err("LAN subnet mask must be contiguous".to_string());
    }

    let ip_bits = u32::from(ip);
    let network = ip_bits & mask_bits;
    let broadcast = network | inverted_mask;
    let host_count = broadcast.saturating_sub(network).saturating_sub(1);
    let gateway_offset = ip_bits.saturating_sub(network);
    if host_count < 1 {
        return Err("LAN subnet does not have enough addresses for DHCP clients".to_string());
    }

    let preferred_start = if host_count >= 100 { 100 } else { 1 };
    let (start, available) = if gateway_offset >= preferred_start {
        let before_gateway = gateway_offset - preferred_start;
        let after_gateway = host_count.saturating_sub(gateway_offset);
        if after_gateway > before_gateway {
            (gateway_offset + 1, after_gateway)
        } else {
            (preferred_start, before_gateway)
        }
    } else {
        (preferred_start, host_count - preferred_start + 1)
    };

    let limit = available.min(max_clients.clamp(1, 150));
    if limit == 0 {
        return Err(
            "LAN subnet has no DHCP client addresses available outside the gateway address"
                .to_string(),
        );
    }

    Ok((start, limit))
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
        assert_eq!(config.max_dhcp_clients, 150);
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
    fn dhcp_pool_stays_within_subnet_and_excludes_gateway() {
        assert_eq!(
            calculate_dhcp_pool("10.0.0.1", "255.255.255.0").unwrap(),
            (100, 150)
        );
        assert_eq!(
            calculate_dhcp_pool_with_limit("10.0.0.1", "255.255.255.0", 40).unwrap(),
            (100, 40)
        );
        assert_eq!(
            calculate_dhcp_pool("10.0.0.1", "255.255.255.128").unwrap(),
            (100, 27)
        );
        assert_eq!(
            calculate_dhcp_pool("10.0.0.1", "255.255.255.192").unwrap(),
            (2, 61)
        );
        assert_eq!(
            calculate_dhcp_pool("10.0.0.2", "255.255.255.252").unwrap(),
            (1, 1)
        );
        assert_eq!(
            calculate_dhcp_pool("10.0.0.200", "255.255.255.0").unwrap(),
            (100, 100)
        );
        assert_eq!(
            calculate_dhcp_pool("10.0.0.100", "255.255.255.0").unwrap(),
            (101, 150)
        );
    }

    #[test]
    fn network_configuration_rejects_zero_dns_port() {
        let mut config = NetworkConfig::default();
        config.portal_dns_port = 0;
        assert!(validate_network_config(&config).is_err());
    }
}
