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
            let mac = parts[1].replace('-', ":").to_ascii_lowercase();
            let groups: Vec<&str> = mac.split(':').collect();
            if groups.len() == 6
                && groups.iter().all(|group| {
                    group.len() == 2
                        && group.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
            {
                return Some(mac);
            }
        }
    }

    None
}

#[cfg(not(windows))]
pub fn get_mac_from_ip(target_ip: &str) -> Option<String> {
    use std::fs::File;
    use std::io::{self, BufRead};
    use std::path::Path;

    let path = Path::new("/proc/net/arp");
    let file = File::open(&path).ok()?;
    let reader = io::BufReader::new(file);

    for line in reader.lines().skip(1).flatten() {
        let parts: Vec<&str> = line.split_whitespace().collect();

        if parts.len() >= 4 {
            let ip = parts[0];
            let mac = parts[3];

            if ip == target_ip && mac != "00:00:00:00:00:00" {
                return Some(mac.to_string());
            }
        }
    }

    None
}