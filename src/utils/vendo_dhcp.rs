use crate::utils::db::{list_vendos, get_vendo_ip_range};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

const VENDO_NETWORK: &str = "vendo";
const VENDO_GATEWAY: &str = "10.40.0.1";
const VENDO_PREFIX: u8 = 24;
const MANAGED_PREFIX: &str = "librefi_vendo_";

fn command_output(program: &str, args: &[&str]) -> Result<Output, String> {
    Command::new(program)
        .args(args)
        .output()
        .map_err(|error| format!("Unable to run {program}: {error}"))
}

fn run_uci(args: &[&str]) -> Result<String, String> {
    let output = command_output("uci", args)?;
    if !output.status.success() {
        return Err(format!(
            "uci {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn verify_vendo_network() -> Result<(), String> {
    let status = command_output("ubus", &["call", "network.interface.vendo", "status"])?;
    if !status.status.success() {
        return Err("Vendo network interface 'vendo' is not configured. Configure VLAN 40 and its network interface before applying DHCP reservations.".to_string());
    }
    let value: serde_json::Value = serde_json::from_slice(&status.stdout)
        .map_err(|_| "Could not read the Vendo network interface status".to_string())?;
    if value.get("up").and_then(serde_json::Value::as_bool) != Some(true) {
        return Err("Vendo network interface is not up. DHCP reservations were not applied.".to_string());
    }
    let gateway_present = value
        .get("ipv4-address")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|addresses| {
            addresses.iter().any(|entry| {
                entry.get("address").and_then(serde_json::Value::as_str) == Some(VENDO_GATEWAY)
                    && entry.get("mask").and_then(serde_json::Value::as_u64) == Some(VENDO_PREFIX as u64)
            })
        });
    if !gateway_present {
        return Err("Vendo network must have gateway 10.40.0.1/24 before DHCP reservations can be applied.".to_string());
    }

    for (key, expected) in [
        ("network.vendo.proto", "static"),
        ("network.vendo.device", "vlan40"),
        ("dhcp.vendo.networkid", "vendo"),
        ("firewall.librefi_vendo_zone.name", "vendo"),
        ("firewall.librefi_vendo_zone.network", "vendo"),
        ("firewall.librefi_vendo_zone.input", "REJECT"),
        ("firewall.librefi_vendo_zone.forward", "REJECT"),
        ("firewall.librefi_vendo_dhcp.src", "vendo"),
        ("firewall.librefi_vendo_dhcp.dest_port", "67"),
        ("firewall.librefi_vendo_dns_udp.dest_port", "5353"),
        ("firewall.librefi_vendo_dns_tcp.dest_port", "5353"),
        ("firewall.librefi_vendo_http.src", "vendo"),
        ("firewall.librefi_vendo_http.dest_port", "80"),
    ] {
        let actual = run_uci(&["-q", "get", key])?;
        if actual != expected {
            return Err(format!("Vendo VLAN firewall/network setting {key} is not configured as expected; DHCP reservations were not applied."));
        }
    }

    let dhcp_interface = run_uci(&["-q", "get", "dhcp.vendo.interface"])?;
    if dhcp_interface != VENDO_NETWORK {
        return Err("The DHCP section 'dhcp.vendo' must serve the 'vendo' network before reservations can be applied.".to_string());
    }
    let dhcp_start = run_uci(&["-q", "get", "dhcp.vendo.start"])?;
    let dhcp_limit = run_uci(&["-q", "get", "dhcp.vendo.limit"])?;
    let start_offset = dhcp_start.parse::<u32>()
        .map_err(|_| "The Vendo DHCP scope start value is invalid".to_string())?;
    let lease_limit = dhcp_limit.parse::<u32>()
        .map_err(|_| "The Vendo DHCP scope limit value is invalid".to_string())?;
    let (pool_start, pool_end) = dhcp_pool_range(start_offset, lease_limit)?;
    let range = get_vendo_ip_range()?;
    let range_start: std::net::Ipv4Addr = range.start_ip.parse()
        .map_err(|_| "Configured Vendo IP range start is invalid".to_string())?;
    let range_end: std::net::Ipv4Addr = range.end_ip.parse()
        .map_err(|_| "Configured Vendo IP range end is invalid".to_string())?;
    if (u32::from(range_start)..=u32::from(range_end))
        .any(|address| (pool_start..=pool_end).contains(&address))
    {
        return Err("The configured static Vendo IP range overlaps the dynamic DHCP pool. Adjust the DHCP pool or static IP range before applying reservations.".to_string());
    }
    Ok(())
}

fn dhcp_pool_range(start_offset: u32, lease_limit: u32) -> Result<(u32, u32), String> {
    let end_offset = start_offset
        .checked_add(lease_limit.saturating_sub(1))
        .ok_or_else(|| "The Vendo DHCP scope has an invalid start/limit for the 10.40.0.0/24 subnet.".to_string())?;
    // dnsmasq start is an offset from the subnet network address (10.40.0.0),
    // not from the gateway address (10.40.0.1).
    if start_offset < 2 || lease_limit == 0 || end_offset > 254 {
        return Err("The Vendo DHCP scope has an invalid start/limit for the 10.40.0.0/24 subnet.".to_string());
    }
    let network_base = u32::from(std::net::Ipv4Addr::new(10, 40, 0, 0));
    Ok((network_base + start_offset, network_base + end_offset))
}

fn managed_section(vendo_id: &str) -> String {
    let suffix: String = vendo_id
        .chars()
        .map(|character| if character.is_ascii_alphanumeric() { character } else { '_' })
        .collect();
    format!("{MANAGED_PREFIX}{suffix}")
}

fn restore_dhcp_backup(path: &str) -> Result<(), String> {
    let copy = command_output("cp", &[path, "/etc/config/dhcp"])?;
    if !copy.status.success() {
        return Err(format!("Could not restore /etc/config/dhcp: {}", String::from_utf8_lossy(&copy.stderr)));
    }
    let _ = command_output("/etc/init.d/dnsmasq", &["restart"]);
    Ok(())
}

/// Apply only LibreFi-owned DHCP host sections. The Vendo network must already
/// exist and be active; unrelated dnsmasq host sections are never modified.
pub fn apply_vendo_dhcp_reservations() -> Result<usize, String> {
    verify_vendo_network()?;

    let range = get_vendo_ip_range()?;
    let vendos = list_vendos()?;
    let mut assignments = Vec::new();
    let mut seen_macs = std::collections::HashSet::new();
    let mut seen_ips = std::collections::HashSet::new();
    let mut seen_sections = std::collections::HashSet::new();

    for vendo in vendos {
        match (vendo.physical_mac, vendo.static_ip) {
            (Some(mac), Some(ip)) => {
                let parsed_ip: std::net::Ipv4Addr = ip.parse()
                    .map_err(|_| format!("Vendo {} has an invalid saved IP address", vendo.vendo_id))?;
                let parsed_mac: Vec<&str> = mac.split(':').collect();
                if parsed_mac.len() != 6 || parsed_mac.iter().any(|part| {
                    part.len() != 2 || !part.chars().all(|character| character.is_ascii_hexdigit())
                }) {
                    return Err(format!("Vendo {} has an invalid saved physical MAC address", vendo.vendo_id));
                }
                let numeric_ip = u32::from(parsed_ip);
                let start_ip: std::net::Ipv4Addr = range.start_ip.parse()
                    .map_err(|_| "Configured Vendo range start is invalid".to_string())?;
                let end_ip: std::net::Ipv4Addr = range.end_ip.parse()
                    .map_err(|_| "Configured Vendo range end is invalid".to_string())?;
                if parsed_ip.octets()[..3] != [10, 40, 0] {
                    return Err(format!("Vendo {} IP is outside the Vendo subnet", vendo.vendo_id));
                }
                if numeric_ip < u32::from(start_ip) || numeric_ip > u32::from(end_ip) {
                    return Err(format!("Vendo {} IP is outside the configured Admin range", vendo.vendo_id));
                }
                if !seen_macs.insert(mac.clone()) || !seen_ips.insert(ip.clone()) {
                    return Err("Duplicate Vendo physical MAC or static IP assignments were found. No DHCP changes were made.".to_string());
                }
                let section = managed_section(&vendo.vendo_id);
                if !seen_sections.insert(section) {
                    return Err("Two Vendo IDs map to the same managed DHCP section name. No DHCP changes were made.".to_string());
                }
                assignments.push((vendo.vendo_id, mac, parsed_ip.to_string()));
            }
            (None, None) => {}
            _ => return Err(format!("Vendo {} must have both a physical MAC and a static IP assigned", vendo.vendo_id)),
        }
    }

    let listed = run_uci(&["show", "dhcp"])?;
    let mut old_sections = Vec::new();
    for line in listed.lines() {
        if let Some(rest) = line.strip_prefix("dhcp.") {
            if let Some((section, _)) = rest.split_once('=') {
                if section.starts_with(MANAGED_PREFIX) && !old_sections.iter().any(|item| item == section) {
                    old_sections.push(section.to_string());
                }
            }
        }
    }

    let backup_path = format!(
        "/tmp/librefi-dhcp-rollback-{}-{}.bak",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()
    );
    let backup = command_output("cp", &["-p", "/etc/config/dhcp", &backup_path])?;
    if !backup.status.success() {
        return Err(format!("Could not back up /etc/config/dhcp: {}", String::from_utf8_lossy(&backup.stderr)));
    }

    let apply_result = (|| -> Result<(), String> {
        for section in &old_sections {
            run_uci(&["-q", "delete", &format!("dhcp.{section}")])?;
        }
        for (vendo_id, mac, ip) in &assignments {
            let section = managed_section(vendo_id);
            run_uci(&["set", &format!("dhcp.{section}=host")])?;
            run_uci(&["set", &format!("dhcp.{section}.name=librefi-{}", section.trim_start_matches(MANAGED_PREFIX))])?;
            run_uci(&["set", &format!("dhcp.{section}.mac={mac}")])?;
            run_uci(&["set", &format!("dhcp.{section}.ip={ip}")])?;
            run_uci(&["add_list", &format!("dhcp.{section}.match_tag=vendo")])?;
        }
        run_uci(&["commit", "dhcp"])?;
        let restart = command_output("/etc/init.d/dnsmasq", &["restart"])?;
        if !restart.status.success() {
            return Err(format!("dnsmasq restart failed: {}", String::from_utf8_lossy(&restart.stderr)));
        }
        Ok(())
    })();

    match apply_result {
        Ok(()) => {
            let _ = std::fs::remove_file(&backup_path);
            Ok(assignments.len())
        }
        Err(error) => {
            let rollback = restore_dhcp_backup(&backup_path);
            let _ = std::fs::remove_file(&backup_path);
            match rollback {
                Ok(()) => Err(format!("DHCP reservation apply failed; the previous DHCP configuration was restored. {error}")),
                Err(rollback_error) => Err(format!("DHCP reservation apply failed: {error}. AUTOMATIC ROLLBACK FAILED: {rollback_error}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{dhcp_pool_range, managed_section};

    #[test]
    fn vendo_dhcp_pool_uses_subnet_network_offset_and_includes_last_valid_host() {
        let (start, end) = dhcp_pool_range(100, 150).unwrap();
        assert_eq!(std::net::Ipv4Addr::from(start).to_string(), "10.40.0.100");
        assert_eq!(std::net::Ipv4Addr::from(end).to_string(), "10.40.0.249");

        let (_, end) = dhcp_pool_range(100, 155).unwrap();
        assert_eq!(std::net::Ipv4Addr::from(end).to_string(), "10.40.0.254");
    }

    #[test]
    fn vendo_dhcp_pool_rejects_network_gateway_and_broadcast_addresses() {
        assert!(dhcp_pool_range(0, 10).is_err());
        assert!(dhcp_pool_range(1, 10).is_err());
        assert!(dhcp_pool_range(251, 5).is_err());
    }

    #[test]
    fn managed_uci_section_names_are_safe_and_stable() {
        assert_eq!(managed_section("vendo-123"), "librefi_vendo_vendo_123");
        assert!(managed_section("vendo/one").chars().all(|character| character.is_ascii_alphanumeric() || character == '_'));
    }
}
