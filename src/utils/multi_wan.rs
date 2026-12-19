use crate::utils::db::{CONFIG_TABLE, get_db};
use redb::ReadableDatabase;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const MULTI_WAN_CONFIG_KEY: &str = "multi_wan";
const MAX_ISPS: usize = 5;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IspConfig {
    pub id: String,
    pub name: String,
    pub interface: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_weight")]
    pub weight: u8,
    #[serde(default)]
    pub backup_only: bool,
}

fn default_true() -> bool {
    true
}
fn default_weight() -> u8 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MultiWanConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub isps: Vec<IspConfig>,
    #[serde(default = "default_failback_delay")]
    pub failback_delay_seconds: u32,
}

fn default_failback_delay() -> u32 {
    300
}

impl Default for MultiWanConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            isps: Vec::new(),
            failback_delay_seconds: default_failback_delay(),
        }
    }
}

fn valid_token(value: &str, max_len: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

pub fn validate_multi_wan_config(config: &MultiWanConfig) -> Result<(), String> {
    if config.isps.len() > MAX_ISPS {
        return Err("LibreFi supports up to five configured ISP connections.".to_string());
    }
    if !(30..=3600).contains(&config.failback_delay_seconds) {
        return Err("Failback delay must be between 30 and 3600 seconds.".to_string());
    }

    let mut ids = HashSet::new();
    let mut interfaces = HashSet::new();
    for isp in &config.isps {
        if !valid_token(&isp.id, 32) {
            return Err("Each ISP needs a valid ID using only letters, numbers, dot, underscore, or hyphen.".to_string());
        }
        if !ids.insert(isp.id.as_str()) {
            return Err(format!("Duplicate ISP ID: {}", isp.id));
        }
        if isp.name.trim().is_empty() || isp.name.trim().len() > 48 {
            return Err("ISP name must contain 1 to 48 characters.".to_string());
        }
        if !valid_token(&isp.interface, 15) {
            return Err(format!(
                "Invalid OpenWrt interface name for ISP '{}'.",
                isp.name
            ));
        }
        if !interfaces.insert(isp.interface.as_str()) {
            return Err(format!(
                "OpenWrt interface '{}' is assigned to more than one ISP.",
                isp.interface
            ));
        }
        if isp.weight > 100 {
            return Err(format!(
                "ISP '{}' weight must be between 0 and 100.",
                isp.name
            ));
        }
    }

    if config.enabled {
        if config.isps.is_empty() {
            return Err("Add at least one ISP before enabling multi-ISP routing.".to_string());
        }
        let has_primary = config
            .isps
            .iter()
            .any(|isp| isp.enabled && !isp.backup_only && isp.weight > 0);
        if !has_primary {
            return Err(
                "At least one enabled primary ISP must have a weight greater than zero."
                    .to_string(),
            );
        }
    }

    Ok(())
}

/// Returns each enabled primary ISP's normalized connection share.
/// Shares are based on configured weights and are not bandwidth guarantees.
pub fn normalized_shares(config: &MultiWanConfig) -> Result<Vec<(String, f64)>, String> {
    validate_multi_wan_config(config)?;
    let eligible: Vec<&IspConfig> = config
        .isps
        .iter()
        .filter(|isp| isp.enabled && !isp.backup_only && isp.weight > 0)
        .collect();
    let total: u32 = eligible.iter().map(|isp| u32::from(isp.weight)).sum();
    if total == 0 {
        return Ok(Vec::new());
    }
    Ok(eligible
        .into_iter()
        .map(|isp| {
            (
                isp.id.clone(),
                f64::from(isp.weight) * 100.0 / f64::from(total),
            )
        })
        .collect())
}

pub fn load_multi_wan_config() -> MultiWanConfig {
    let db = get_db();
    let Ok(read_txn) = db.begin_read() else {
        return MultiWanConfig::default();
    };
    let Ok(table) = read_txn.open_table(CONFIG_TABLE) else {
        return MultiWanConfig::default();
    };
    let Some(value) = table.get(MULTI_WAN_CONFIG_KEY).ok().flatten() else {
        return MultiWanConfig::default();
    };
    match serde_json::from_str::<MultiWanConfig>(value.value()) {
        Ok(config) if validate_multi_wan_config(&config).is_ok() => config,
        _ => {
            eprintln!("[WARN] Stored multi-ISP configuration is invalid; using disabled defaults.");
            MultiWanConfig::default()
        }
    }
}

pub fn save_multi_wan_config(config: &MultiWanConfig) -> Result<(), String> {
    validate_multi_wan_config(config)?;
    let json = serde_json::to_string(config).map_err(|error| error.to_string())?;
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    {
        let mut table = write_txn
            .open_table(CONFIG_TABLE)
            .map_err(|error| error.to_string())?;
        table
            .insert(MULTI_WAN_CONFIG_KEY, json.as_str())
            .map_err(|error| error.to_string())?;
    }
    write_txn.commit().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isp(id: &str, interface: &str, weight: u8) -> IspConfig {
        IspConfig {
            id: id.to_string(),
            name: id.to_uppercase(),
            interface: interface.to_string(),
            enabled: true,
            weight,
            backup_only: false,
        }
    }

    #[test]
    fn normalizes_weights_without_requiring_them_to_total_100() {
        let config = MultiWanConfig {
            enabled: true,
            isps: vec![isp("isp1", "wan", 20), isp("isp2", "wan2", 20)],
            ..MultiWanConfig::default()
        };
        let shares = normalized_shares(&config).unwrap();
        assert_eq!(shares.len(), 2);
        assert!((shares[0].1 - 50.0).abs() < 0.001);
        assert!((shares[1].1 - 50.0).abs() < 0.001);
    }

    #[test]
    fn normalizes_unequal_weights_and_excludes_zero_weight() {
        let config = MultiWanConfig {
            enabled: true,
            isps: vec![isp("isp1", "wan", 70), isp("isp2", "wan2", 30)],
            ..MultiWanConfig::default()
        };
        let shares = normalized_shares(&config).unwrap();
        assert_eq!(shares.len(), 2);
        assert!((shares[0].1 - 70.0).abs() < 0.001);
        assert!((shares[1].1 - 30.0).abs() < 0.001);
    }

    #[test]
    fn excludes_disabled_and_backup_isps_from_primary_shares() {
        let mut backup = isp("backup", "wan2", 50);
        backup.backup_only = true;
        let config = MultiWanConfig {
            enabled: true,
            isps: vec![isp("isp1", "wan", 10), backup],
            ..MultiWanConfig::default()
        };
        let shares = normalized_shares(&config).unwrap();
        assert_eq!(shares, vec![("isp1".to_string(), 100.0)]);
    }

    #[test]
    fn rejects_duplicate_interfaces_and_all_zero_primary_weights() {
        let duplicate = MultiWanConfig {
            enabled: true,
            isps: vec![isp("isp1", "wan", 10), isp("isp2", "wan", 20)],
            ..MultiWanConfig::default()
        };
        assert!(validate_multi_wan_config(&duplicate).is_err());

        let zero = MultiWanConfig {
            enabled: true,
            isps: vec![isp("isp1", "wan", 0), isp("isp2", "wan2", 0)],
            ..MultiWanConfig::default()
        };
        assert!(validate_multi_wan_config(&zero).is_err());
    }

    #[test]
    fn rejects_shell_metacharacters_in_interface_and_id() {
        let config = MultiWanConfig {
            enabled: true,
            isps: vec![isp("isp;reboot", "wan", 10)],
            ..MultiWanConfig::default()
        };
        assert!(validate_multi_wan_config(&config).is_err());
        let config = MultiWanConfig {
            enabled: true,
            isps: vec![isp("isp1", "wan;reboot", 10)],
            ..MultiWanConfig::default()
        };
        assert!(validate_multi_wan_config(&config).is_err());
    }

    #[test]
    fn empty_config_is_valid_when_multi_wan_is_disabled() {
        assert!(validate_multi_wan_config(&MultiWanConfig::default()).is_ok());
        assert!(
            normalized_shares(&MultiWanConfig::default())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn accepts_five_isp_entries_and_rejects_six() {
        let five = MultiWanConfig {
            enabled: true,
            isps: vec![
                isp("isp1", "wan", 1),
                isp("isp2", "wan2", 1),
                isp("isp3", "wan3", 1),
                isp("isp4", "wan4", 1),
                isp("isp5", "wan5", 1),
            ],
            ..MultiWanConfig::default()
        };
        assert!(validate_multi_wan_config(&five).is_ok());

        let mut six = five;
        six.isps.push(isp("isp6", "wan6", 1));
        assert_eq!(
            validate_multi_wan_config(&six),
            Err("LibreFi supports up to five configured ISP connections.".to_string())
        );
    }
}
