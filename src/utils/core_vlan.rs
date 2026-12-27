use std::process::{Command, Output};

const VLAN_IDS: [u16; 4] = [10, 20, 30, crate::utils::vendo_network::VENDO_VLAN_ID];

fn command_output(program: &str, args: &[&str]) -> Result<Output, String> {
    Command::new(program)
        .args(args)
        .output()
        .map_err(|error| format!("Unable to run {program}: {error}"))
}

fn valid_interface_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

fn available_interfaces() -> Vec<String> {
    let mut names = std::fs::read_dir("/sys/class/net")
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            valid_interface_name(&name).then_some(name)
        })
        .collect::<Vec<_>>();
    names.sort();
    names
}

fn uci_get(key: &str) -> Option<String> {
    let output = command_output("uci", &["-q", "get", key]).ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Read-only status for the manually configured OpenWrt customer and WAN
/// logical interfaces. VLAN membership and tagging remain an OpenWrt/switch
/// responsibility and are not inferred from interface names.
pub fn network_status() -> serde_json::Value {
    let mut interfaces = serde_json::Map::new();

    for name in ["lan", "wan", "wan2"] {
        let configured = uci_get(&format!("network.{name}")).is_some();

        let status = command_output(
            "ubus",
            &["call", &format!("network.interface.{name}"), "status"],
        )
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok());

        let device = status
            .as_ref()
            .and_then(|value| value.get("l3_device").or_else(|| value.get("device")))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .or_else(|| uci_get(&format!("network.{name}.device")));

        interfaces.insert(
            name.to_string(),
            serde_json::json!({
                "configured": configured,
                "up": status.as_ref()
                    .and_then(|value| value.get("up"))
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                "device": device
            }),
        );
    }

    let lan_configured = interfaces
        .get("lan")
        .and_then(|value| value.get("configured"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let any_wan_configured = ["wan", "wan2"].iter().any(|name| {
        interfaces
            .get(*name)
            .and_then(|value| value.get("configured"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    });

    serde_json::json!({
        "vlan_ids": VLAN_IDS,
        "available_interfaces": available_interfaces(),
        "interfaces": interfaces,
        "configured": lan_configured && any_wan_configured,
        "note": "Interface presence only. Verify VLAN IDs, tagging, and switch port membership in OpenWrt and on the managed switch."
    })
}

/// Read the customer VLAN's live OpenWrt settings. This is intentionally
/// read-only: all network changes remain the responsibility of LuCI/UCI.
pub fn installation_network_status() -> serde_json::Value {
    fn output(program: &str, args: &[&str]) -> Option<String> {
        let result = Command::new(program).args(args).output().ok()?;
        result
            .status
            .success()
            .then(|| String::from_utf8_lossy(&result.stdout).trim().to_string())
    }
    fn interface_status(name: &str) -> Option<serde_json::Value> {
        let raw = output(
            "ubus",
            &["call", &format!("network.interface.{name}"), "status"],
        )?;
        serde_json::from_str(&raw).ok()
    }
    fn address(status: &serde_json::Value) -> Option<(String, String)> {
        let item = status.get("ipv4-address")?.as_array()?.first()?;
        let ip = item.get("address")?.as_str()?.to_string();
        let prefix = item.get("mask")?.as_u64()?;
        if prefix > 32 {
            return None;
        }
        let mask = if prefix == 0 {
            0
        } else {
            u32::MAX << (32 - prefix as u32)
        };
        Some((ip, std::net::Ipv4Addr::from(mask).to_string()))
    }
    fn uci(key: &str) -> Option<String> {
        output("uci", &["-q", "get", key]).filter(|value| !value.is_empty())
    }
    fn uci_list(key: &str) -> Vec<String> {
        uci(key)
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_string)
            .collect()
    }

    let customer = interface_status("lan30");
    let management = interface_status("lan");
    let customer_address = customer.as_ref().and_then(address);
    let management_address = management.as_ref().and_then(address);
    let customer_device = customer
        .as_ref()
        .and_then(|v| v.get("l3_device").or_else(|| v.get("device")))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let dns_port = uci("dhcp.@dnsmasq[0].port")
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(53);
    let upstream_dns = uci_list("dhcp.@dnsmasq[0].server");
    let dhcp_start = uci("dhcp.lan30.start").unwrap_or_default();
    let dhcp_limit = uci("dhcp.lan30.limit").unwrap_or_default();
    let dhcp_dns = uci_list("dhcp.lan30.dhcp_option")
        .iter()
        .find_map(|option| option.strip_prefix("6,").map(str::to_string));
    let luci_port = uci_list("uhttpd.main.listen_http")
        .iter()
        .find_map(|listen| {
            let (host, port) = listen.rsplit_once(':')?;
            (host
                == management_address
                    .as_ref()
                    .map(|v| v.0.as_str())
                    .unwrap_or(""))
            .then(|| port.to_string())
        })
        .unwrap_or_else(|| "8081".to_string());
    let luci_url = management_address
        .as_ref()
        .map(|(ip, _)| format!("http://{ip}:{luci_port}/cgi-bin/luci"));

    serde_json::json!({
        "available": customer_address.is_some() && customer_device.is_some(),
        "customer_interface": "lan30",
        "device": customer_device,
        "gateway": customer_address.as_ref().map(|v| v.0.clone()),
        "netmask": customer_address.as_ref().map(|v| v.1.clone()),
        "dns_port": dns_port,
        "upstream_dns": upstream_dns,
        "dhcp_start": dhcp_start,
        "dhcp_limit": dhcp_limit,
        "dhcp_dns": dhcp_dns,
        "management_ip": management_address.as_ref().map(|v| v.0.clone()),
        "management_netmask": management_address.as_ref().map(|v| v.1.clone()),
        "luci_url": luci_url,
        "message": if customer_address.is_some() && customer_device.is_some() {
            "Live values read from OpenWrt. Change them in LuCI, apply the changes, then refresh this page."
        } else {
            "Unable to read the customer VLAN 30 interface. Confirm that the OpenWrt logical interface lan30 is configured and active."
        }
    })
}

/// Build the captive-portal runtime configuration from live OpenWrt values.
pub fn installation_network_config() -> Result<crate::utils::network_config::NetworkConfig, String>
{
    let status = installation_network_status();
    let available = status
        .get("available")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if !available {
        return Err(status
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Customer VLAN 30 is unavailable")
            .to_string());
    }
    let config = crate::utils::network_config::NetworkConfig {
        lan_iface: status
            .get("device")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string(),
        portal_ip: status
            .get("gateway")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string(),
        lan_netmask: status
            .get("netmask")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string(),
        portal_dns_port: status
            .get("dns_port")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u16,
        upstream_dns: status
            .get("upstream_dns")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .filter(|items: &Vec<String>| !items.is_empty())
            .unwrap_or_else(|| vec!["1.1.1.1".to_string(), "8.8.8.8".to_string()]),
        management_ip: status
            .get("management_ip")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("192.168.1.1")
            .to_string(),
        management_netmask: status
            .get("management_netmask")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("255.255.255.0")
            .to_string(),
    };
    crate::utils::network_config::validate_network_config(&config)?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::VLAN_IDS;

    #[test]
    fn core_vlan_ids_are_stable() {
        assert_eq!(VLAN_IDS, [10, 20, 30, 40]);
    }
}
