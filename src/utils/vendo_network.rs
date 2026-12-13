use std::process::Command;

const VENDO_GATEWAY: &str = "10.40.0.1";
const VENDO_VLAN_ID: u16 = 40;

/// Read-only status for the manually configured OpenWrt Vendo interface.
/// This module never creates or modifies UCI network, DHCP, or firewall
/// configuration.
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

    serde_json::json!({
        "configured": configured,
        "interface_up": interface_up,
        "gateway": VENDO_GATEWAY,
        "gateway_present": gateway_present,
        "device": device,
        "vlan_id": VENDO_VLAN_ID,
        "note": "Interface status only. Configure VLAN 40, DHCP, and firewall isolation manually in OpenWrt."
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
