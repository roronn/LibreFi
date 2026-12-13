use crate::utils::db::{CONFIG_TABLE, get_db};
use redb::ReadableDatabase;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;

const CONFIG_KEY: &str = "vendo_network";
const VENDO_GATEWAY: &str = "10.40.0.1";
const VENDO_VLAN_ID: u16 = 40;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct VendoNetworkConfig {
    pub parent_iface: String,
}

/// Read the previously selected trunk metadata used by the retained VLAN
/// status checks. This does not configure or modify OpenWrt networking.
pub fn load_config() -> VendoNetworkConfig {
    let db = get_db();
    let Ok(txn) = db.begin_read() else { return VendoNetworkConfig::default(); };
    let Ok(table) = txn.open_table(CONFIG_TABLE) else { return VendoNetworkConfig::default(); };
    table.get(CONFIG_KEY).ok().flatten()
        .and_then(|value| serde_json::from_str(value.value()).ok())
        .unwrap_or_default()
}

fn valid_iface_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 15
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

/// Detect physical Ethernet interfaces for read-only network diagnostics.
pub fn physical_interfaces() -> Vec<String> {
    let mut interfaces = std::fs::read_dir("/sys/class/net")
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if name == "lo" || name.contains('.') || name.starts_with("br")
                || name.starts_with("wl") || name.starts_with("phy")
                || entry.path().join("wireless").exists()
                || name.starts_with("docker") || name.starts_with("veth")
                || name.starts_with("tun") || name.starts_with("tap")
                || !entry.path().join("device").exists()
            {
                return None;
            }
            valid_iface_name(&name).then_some(name)
        })
        .collect::<Vec<_>>();
    interfaces.sort();
    interfaces
}

/// Resolve a detected physical NIC to its bridge master for status reporting.
/// No VLAN or bridge configuration is changed.
pub fn resolve_vlan_parent(physical_iface: &str) -> Result<String, String> {
    if !valid_iface_name(physical_iface)
        || !physical_interfaces().contains(&physical_iface.to_string())
        || !Path::new(&format!("/sys/class/net/{physical_iface}/device")).exists()
    {
        return Err("The selected VLAN trunk is not a detected physical Ethernet interface.".to_string());
    }

    let master_path_string = format!("/sys/class/net/{physical_iface}/master");
    let master_path = Path::new(&master_path_string);
    if !master_path.exists() {
        return Ok(physical_iface.to_string());
    }

    let master = std::fs::read_link(master_path)
        .map_err(|error| format!("Unable to inspect the selected trunk's network master: {error}"))?;
    let master_name = master.file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "The selected physical trunk has an invalid network master.".to_string())?;
    if !valid_iface_name(master_name)
        || !Path::new(&format!("/sys/class/net/{master_name}/bridge")).exists()
    {
        return Err(format!("The selected physical trunk is attached to {master_name}, which is not a Linux bridge."));
    }

    let filtering_path = format!("/sys/class/net/{master_name}/bridge/vlan_filtering");
    let filtering = std::fs::read_to_string(&filtering_path)
        .map_err(|error| format!("Unable to inspect VLAN filtering on bridge {master_name}: {error}"))?;
    match filtering.trim() {
        "0" => {}
        "1" => return Err(format!("Bridge {master_name} has VLAN filtering enabled. The existing trunk diagnostics cannot validate this configuration; no changes were made.")),
        value => return Err(format!("Bridge {master_name} reported an unexpected VLAN filtering value '{value}'; refusing to resolve the trunk.")),
    }
    Ok(master_name.to_string())
}

/// Read-only status for the Vendo interface configured manually in OpenWrt.
/// This module intentionally does not create or modify UCI network, DHCP, or
/// firewall configuration.
pub fn network_status() -> serde_json::Value {
    let configured = Command::new("uci")
        .args(["-q", "get", "network.vendo"])
        .output()
        .is_ok_and(|output| output.status.success());

    let status = Command::new("ubus")
        .args(["call", "network.interface.vendo", "status"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok());

    let interface_up = status
        .as_ref()
        .and_then(|value| value.get("up"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let device = status
        .as_ref()
        .and_then(|value| value.get("device").or_else(|| value.get("l3_device")))
        .and_then(serde_json::Value::as_str);
    let gateway_present = status
        .as_ref()
        .and_then(|value| value.get("ipv4-address"))
        .and_then(serde_json::Value::as_array)
        .is_some_and(|addresses| {
            addresses.iter().any(|entry| {
                entry.get("address").and_then(serde_json::Value::as_str) == Some(VENDO_GATEWAY)
                    && entry.get("mask").and_then(serde_json::Value::as_u64) == Some(24)
            })
        });

    let config = load_config();
    serde_json::json!({
        "physical_interfaces": physical_interfaces(),
        "parent_iface": config.parent_iface,
        "vlan_parent_iface": resolve_vlan_parent(&config.parent_iface).ok(),
        "configured": configured,
        "interface_up": interface_up,
        "gateway": VENDO_GATEWAY,
        "gateway_present": gateway_present,
        "device": device,
        "vlan_id": VENDO_VLAN_ID
    })
}

#[cfg(test)]
mod tests {
    use super::{valid_iface_name, VENDO_GATEWAY, VENDO_VLAN_ID};

    #[test]
    fn validates_interface_names() {
        assert!(valid_iface_name("enp2s0"));
        assert!(!valid_iface_name("eth0;reboot"));
        assert!(!valid_iface_name("this-interface-name-is-too-long"));
    }

    #[test]
    fn vendo_network_defaults_are_stable() {
        assert_eq!(VENDO_GATEWAY, "10.40.0.1");
        assert_eq!(VENDO_VLAN_ID, 40);
    }
}
