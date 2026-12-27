use std::net::Ipv4Addr;
use std::process::Command;

pub const VENDO_GATEWAY: &str = "10.40.0.1";
pub const VENDO_VLAN_ID: u16 = 40;
pub const VENDO_NETWORK: &str = "10.40.0.0";
pub const VENDO_SUBNET_OCTETS: [u8; 3] = [10, 40, 0];

fn uci_get(key: &str) -> Option<String> {
    let output = Command::new("uci").args(["-q", "get", key]).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn interface_status(name: &str) -> Option<serde_json::Value> {
    let output = Command::new("ubus")
        .args(["call", &format!("network.interface.{name}"), "status"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| serde_json::from_slice(&output.stdout).ok())
        .flatten()
}

/// Read-only status for the manually configured OpenWrt Vendo interface and DHCP scope.
/// This module never creates or modifies UCI network, DHCP, or firewall configuration.
pub fn network_status() -> serde_json::Value {
    let configured = uci_get("network.vendo").is_some();
    let status = interface_status("vendo");
    let interface_up = status
        .as_ref()
        .and_then(|value| value.get("up"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let device = status
        .as_ref()
        .and_then(|value| value.get("device").or_else(|| value.get("l3_device")))
        .and_then(serde_json::Value::as_str);
    let actual_gateway = status
        .as_ref()
        .and_then(|value| value.get("ipv4-address"))
        .and_then(serde_json::Value::as_array)
        .and_then(|addresses| addresses.first())
        .and_then(|entry| entry.get("address"))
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

    // OpenWrt DHCP start is an offset from the subnet network address;
    // limit is the number of addresses in the pool.
    let dhcp_interface = uci_get("dhcp.vendo.interface");
    let dhcp_start = uci_get("dhcp.vendo.start").and_then(|value| value.parse::<u32>().ok());
    let dhcp_limit = uci_get("dhcp.vendo.limit").and_then(|value| value.parse::<u32>().ok());
    let network_base = u32::from(
        VENDO_NETWORK
            .parse::<Ipv4Addr>()
            .expect("valid Vendo subnet"),
    );
    let range_offsets = dhcp_start.zip(dhcp_limit).and_then(|(start, limit)| {
        let end = start.checked_add(limit)?.checked_sub(1)?;
        (dhcp_interface.as_deref() == Some("vendo") && start >= 2 && limit > 0 && end <= 254)
            .then_some((start, end))
    });
    let dhcp_range = range_offsets.map(|(start, end)| {
        (
            Ipv4Addr::from(network_base + start).to_string(),
            Ipv4Addr::from(network_base + end).to_string(),
        )
    });
    let dhcp_configured = dhcp_range.is_some();

    serde_json::json!({
        "configured": configured,
        "interface_up": interface_up,
        "gateway": actual_gateway,
        "gateway_present": gateway_present,
        "device": device,
        "vlan_id": VENDO_VLAN_ID,
        "dhcp_configured": dhcp_configured,
        "dhcp_start": dhcp_start,
        "dhcp_limit": dhcp_limit,
        "dhcp_range_start": dhcp_range.as_ref().map(|range| range.0.clone()),
        "dhcp_range_end": dhcp_range.as_ref().map(|range| range.1.clone()),
        "note": "Live Vendo interface and DHCP values read from OpenWrt. Change them in LuCI, then refresh this page."
    })
}

#[cfg(test)]
mod tests {
    use super::{VENDO_GATEWAY, VENDO_VLAN_ID};

    #[test]
    fn vendo_network_defaults_are_stable() {
        assert_eq!(VENDO_GATEWAY, "10.40.0.1");
        assert_eq!(VENDO_VLAN_ID, 40);
    }
}
