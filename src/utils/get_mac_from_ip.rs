#[cfg(windows)]
pub fn get_mac_from_ip(target_ip: &str) -> Option<String> {
    // Use the real Windows ARP cache for LAN development. Never substitute a
    // fabricated MAC address, which could associate unrelated devices.
    let output = std::process::Command::new("arp")
        .args(["-a", target_ip])
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 && parts[0] == target_ip {
            if let Some(mac) = normalize_mac(parts[1]) {
                return Some(mac);
            }
        }
    }

    None
}

#[cfg(any(not(windows), test))]
fn normalize_mac(value: &str) -> Option<String> {
    let mac = value.replace('-', ":").to_ascii_lowercase();
    let groups: Vec<&str> = mac.split(':').collect();
    if groups.len() != 6
        || !groups
            .iter()
            .all(|group| group.len() == 2 && group.bytes().all(|byte| byte.is_ascii_hexdigit()))
        || mac == "00:00:00:00:00:00"
        || (u8::from_str_radix(groups[0], 16).ok()? & 1) != 0
    {
        return None;
    }
    Some(mac)
}

#[cfg(any(not(windows), test))]
fn mac_from_dhcp_leases(contents: &str, target_ip: &str, now: u64) -> Option<String> {
    let target: std::net::Ipv4Addr = target_ip.parse().ok()?;

    for line in contents.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        // dnsmasq lease format:
        // expiry-epoch mac-address IPv4-address hostname client-id
        if parts.len() < 4 || parts[2].parse::<std::net::Ipv4Addr>().ok() != Some(target) {
            continue;
        }

        let expires_at = parts[0].parse::<u64>().ok()?;
        // dnsmasq uses 0 for a lease without a finite expiry.
        if expires_at != 0 && expires_at <= now {
            continue;
        }

        if let Some(mac) = normalize_mac(parts[1]) {
            return Some(mac);
        }
    }

    None
}

#[cfg(not(windows))]
pub fn get_mac_from_ip(target_ip: &str) -> Option<String> {
    use std::io::{BufRead, BufReader};
    use std::path::Path;

    // Prefer the live neighbor/ARP table. A DHCP lease is a fallback because
    // OpenWrt may not have populated /proc/net/arp yet when the customer joins.
    if let Ok(file) = std::fs::File::open(Path::new("/proc/net/arp")) {
        let reader = BufReader::new(file);
        for line in reader.lines().skip(1).flatten() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 4 && parts[0] == target_ip {
                if let Some(mac) = normalize_mac(parts[3]) {
                    return Some(mac);
                }
            }
        }
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    let leases = std::fs::read_to_string("/tmp/dhcp.leases").ok()?;
    mac_from_dhcp_leases(&leases, target_ip, now)
}

#[cfg(test)]
mod tests {
    use super::mac_from_dhcp_leases;

    #[test]
    fn dhcp_lease_fallback_resolves_the_matching_active_client() {
        let leases =
            "1798551892 36:8a:7b:25:b1:1d 10.0.0.222 TECNO-SPARK-Go-2024 01:36:8a:7b:25:b1:1d\n";
        assert_eq!(
            mac_from_dhcp_leases(leases, "10.0.0.222", 1798551000),
            Some("36:8a:7b:25:b1:1d".to_string())
        );
    }

    #[test]
    fn dhcp_lease_fallback_rejects_expired_wrong_ip_and_invalid_macs() {
        let leases = concat!(
            "100 36:8a:7b:25:b1:1d 10.0.0.222 expired 01:36:8a:7b:25:b1:1d\n",
            "200 36:8a:7b:25:b1:1d 10.0.0.223 other 01:36:8a:7b:25:b1:1d\n",
            "300 01:00:00:00:00:01 10.0.0.222 multicast 01:00:00:00:00:01\n",
        );
        assert_eq!(mac_from_dhcp_leases(leases, "10.0.0.222", 150), None);
    }

    #[test]
    fn zero_expiry_dhcp_lease_is_treated_as_non_expiring() {
        let leases = "0 56:ce:a3:cf:9f:ef 10.0.0.120 POCO-F9-Pro 01:56:ce:a3:cf:9f:ef\n";
        assert_eq!(
            mac_from_dhcp_leases(leases, "10.0.0.120", 1798551000),
            Some("56:ce:a3:cf:9f:ef".to_string())
        );
    }
}
