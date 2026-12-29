use std::collections::HashSet;
use std::net::Ipv4Addr;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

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

fn parse_active_dhcp_lease_ips(contents: &str, now: u64) -> HashSet<String> {
    contents
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 3 {
                return None;
            }
            let expires = fields[0].parse::<u64>().ok()?;
            if expires != 0 && expires <= now {
                return None;
            }
            fields[2].parse::<Ipv4Addr>().ok().map(|ip| ip.to_string())
        })
        .collect()
}

/// Read active IPv4 leases from the dnsmasq lease file used by OpenWrt.
/// A missing/unreadable lease file is an error so callers can fail closed.
pub fn active_dhcp_lease_ips() -> Result<HashSet<String>, String> {
    let lease_file = uci_get("dhcp.@dnsmasq[0].leasefile")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/tmp/dhcp.leases".to_string());
    let contents = std::fs::read_to_string(&lease_file).map_err(|_| {
        "Unable to read the active OpenWrt DHCP lease file; IP availability cannot be verified."
            .to_string()
    })?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_secs();
    Ok(parse_active_dhcp_lease_ips(&contents, now))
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
    let active_leases = if dhcp_configured {
        active_dhcp_lease_ips().ok()
    } else {
        None
    };
    let dhcp_leases_available = active_leases.is_some();
    let active_dhcp_lease_count = active_leases.as_ref().map(|leases| {
        leases
            .iter()
            .filter(|ip| {
                ip.parse::<Ipv4Addr>().ok().is_some_and(|address| {
                    let numeric = u32::from(address);
                    range_offsets.is_some_and(|(start, end)| numeric >= start && numeric <= end)
                })
            })
            .count()
    });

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
        "dhcp_leases_available": dhcp_leases_available,
        "active_dhcp_lease_count": active_dhcp_lease_count,
        "note": "Live Vendo interface and DHCP values read from OpenWrt. Change them in LuCI, then refresh this page."
    })
}

#[cfg(test)]
mod tests {
    use super::{VENDO_GATEWAY, VENDO_VLAN_ID, parse_active_dhcp_lease_ips};

    #[test]
    fn vendo_network_defaults_are_stable() {
        assert_eq!(VENDO_GATEWAY, "10.40.0.1");
        assert_eq!(VENDO_VLAN_ID, 40);
    }

    #[test]
    fn active_dhcp_lease_parser_ignores_expired_and_invalid_entries() {
        let leases = parse_active_dhcp_lease_ips(
            concat!(
                "999 aa:bb:cc:dd:ee:01 10.40.0.10 vendo-old *\n",
                "1001 aa:bb:cc:dd:ee:02 10.40.0.11 vendo-live *\n",
                "0 aa:bb:cc:dd:ee:03 10.40.0.12 static-vendo *\n",
                "not-a-time aa:bb:cc:dd:ee:04 10.40.0.13 invalid *\n",
                "1001 aa:bb:cc:dd:ee:05 not-an-ip invalid *\n"
            ),
            1000,
        );

        assert_eq!(
            leases,
            ["10.40.0.11".to_string(), "10.40.0.12".to_string()]
                .into_iter()
                .collect()
        );
    }
}
