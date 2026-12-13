use crate::utils::db::{CONFIG_TABLE, USERS_TABLE, User, get_db};
use redb::{ReadableDatabase, ReadableTable};
use std::net::Ipv4Addr;
use std::process::Command;
use std::time::SystemTime;

fn valid_linux_interface_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

/// Resolve an OpenWrt logical WAN interface (for example, "wan2") to
/// the actual Linux device used by nftables' oifname match.
pub fn resolve_wan_device(logical_iface: &str, lan_iface: &str) -> Result<String, String> {
    if !valid_linux_interface_name(logical_iface) {
        return Err(format!("Invalid OpenWrt WAN interface name: {logical_iface}"));
    }

    let ubus = Command::new("ubus")
        .args(["call", &format!("network.interface.{logical_iface}"), "status"])
        .output();

    if let Ok(output) = ubus {
        if output.status.success() {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&output.stdout) {
                for key in ["l3_device", "device"] {
                    if let Some(device) = value.get(key).and_then(|item| item.as_str()) {
                        if valid_linux_interface_name(device)
                            && device != lan_iface
                            && interface_exists(device)
                        {
                            return Ok(device.to_string());
                        }
                    }
                }
            }
        }
    }

    for key in ["device", "ifname"] {
        let output = Command::new("uci")
            .args(["-q", "get", &format!("network.{logical_iface}.{key}")])
            .output();
        if let Ok(output) = output {
            if output.status.success() {
                let device = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if valid_linux_interface_name(&device)
                    && device != lan_iface
                    && interface_exists(&device)
                {
                    return Ok(device);
                }
            }
        }
    }

    Err(format!(
        "Unable to resolve OpenWrt WAN interface '{logical_iface}' to an existing Linux device. Check its Network > Interfaces configuration."
    ))
}

pub fn detect_wan_iface(lan_iface: &str) -> Result<String, String> {
    let candidates = [
        ("ubus", vec!["call", "network.interface.wan", "status"]),
        ("uci", vec!["-q", "get", "network.wan.device"]),
        ("uci", vec!["-q", "get", "network.wan.ifname"]),
    ];

    for (program, args) in candidates {
        let Ok(output) = Command::new(program).args(args).output() else {
            continue;
        };
        if !output.status.success() {
            continue;
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let candidate = if program == "ubus" {
            serde_json::from_slice::<serde_json::Value>(&output.stdout)
                .ok()
                .and_then(|value| {
                    value
                        .get("l3_device")
                        .or_else(|| value.get("device"))
                        .and_then(|device| device.as_str())
                        .map(str::to_string)
                })
                .unwrap_or_default()
        } else {
            stdout.split_whitespace().next().unwrap_or("").trim().to_string()
        };

        if valid_linux_interface_name(&candidate)
            && candidate != lan_iface
            && interface_exists(&candidate)
        {
            return Ok(candidate);
        }
    }

    Err("Unable to detect the configured WAN interface. Set the OpenWrt logical WAN interface in Admin > Settings.".to_string())
}

fn interface_exists(name: &str) -> bool {
    valid_linux_interface_name(name)
        && Command::new("ip")
            .args(["link", "show", "dev", name])
            .output()
            .is_ok_and(|output| output.status.success())
}

pub fn run_sh_cmd(cmd: &str, ignore_errors: bool) -> Result<(), String> {
    let output = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .output()
        .map_err(|error| format!("Failed to execute runtime firewall command: {error}"))?;

    if !output.status.success() && !ignore_errors {
        return Err(format!(
            "Runtime firewall command failed with status {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    Ok(())
}

/// Install only LibreFi's runtime captive-portal nftables rules.
/// OpenWrt network, DHCP, DNS, firewall UCI, LuCI and mwan3 configuration
/// must be provisioned manually and are never rewritten by this function.
pub fn setup_captive_portal(
    lan_iface: &str,
    wan_ifaces: &[String],
    portal_ip: &str,
    portal_dns_port: u16,
) -> Result<(), String> {
    if !valid_linux_interface_name(lan_iface) || !interface_exists(lan_iface) {
        return Err(format!("Configured customer LAN interface '{lan_iface}' does not exist."));
    }
    if wan_ifaces.is_empty() {
        return Err("At least one manually configured WAN interface is required for captive-portal NAT.".to_string());
    }
    for wan_iface in wan_ifaces {
        if !valid_linux_interface_name(wan_iface) || wan_iface == lan_iface {
            return Err(format!("Invalid or conflicting WAN device: '{wan_iface}'"));
        }
        if !interface_exists(wan_iface) {
            return Err(format!("Configured WAN device '{wan_iface}' does not exist."));
        }
    }
    let portal_ip: Ipv4Addr = portal_ip.parse()
        .map_err(|_| "Portal IP must be a valid IPv4 address.".to_string())?;
    if portal_dns_port == 0 {
        return Err("Captive DNS port must be between 1 and 65535.".to_string());
    }
    if !Command::new("nft").arg("--version").output().is_ok_and(|output| output.status.success()) {
        return Err("nftables is unavailable. Install the OpenWrt nftables package before starting LibreFi.".to_string());
    }

    // Snapshot only LibreFi's own runtime nftables table. No OpenWrt UCI
    // configuration files or services are modified.
    let snapshot_dir = format!(
        "/tmp/librefi-nft-rollback-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos()
    );
    let snapshot = format!(r#"
        set -e
        mkdir -p '{snapshot_dir}'
        if nft list table inet librefi > '{snapshot_dir}/librefi.nft' 2>/dev/null; then
            echo present > '{snapshot_dir}/present'
        fi
    "#);
    run_sh_cmd(&snapshot, false)?;

    match setup_captive_portal_inner(lan_iface, wan_ifaces, &portal_ip.to_string(), portal_dns_port) {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&snapshot_dir);
            Ok(())
        }
        Err(error) => {
            let rollback = format!(r#"
                set -e
                nft delete table inet librefi 2>/dev/null || true
                if [ -f '{snapshot_dir}/present' ]; then
                    nft -f '{snapshot_dir}/librefi.nft'
                fi
            "#);
            let rollback_result = run_sh_cmd(&rollback, false);
            let _ = std::fs::remove_dir_all(&snapshot_dir);
            match rollback_result {
                Ok(()) => Err(format!("Captive-portal runtime rules failed; the previous LibreFi nftables table was restored. {error}")),
                Err(rollback_error) => Err(format!("Captive-portal runtime rules failed: {error}. AUTOMATIC NFTABLES ROLLBACK FAILED: {rollback_error}")),
            }
        }
    }
}

fn setup_captive_portal_inner(
    lan_iface: &str,
    wan_ifaces: &[String],
    portal_ip: &str,
    portal_dns_port: u16,
) -> Result<(), String> {
    let mut commands = vec![
        ("nft add table inet librefi".to_string(), true),
        ("nft delete chain inet librefi captive_mangle".to_string(), true),
        ("nft delete chain inet librefi captive_nat".to_string(), true),
        ("nft delete chain inet librefi captive_forward".to_string(), true),
        ("nft delete chain inet librefi captive_mangle_post".to_string(), true),
        ("nft delete chain inet librefi captive_nat_post".to_string(), true),
        ("nft delete set inet librefi allowed_macs".to_string(), true),
        (r#"nft add set inet librefi allowed_macs { type ether_addr\\; flags timeout\\; }"#.to_string(), false),

        (r#"nft add chain inet librefi captive_mangle { type filter hook prerouting priority -150 \\; }"#.to_string(), false),
        (format!(r#"nft add rule inet librefi captive_mangle iifname "{}" ether saddr @allowed_macs return"#, lan_iface), false),
        (format!(r#"nft add rule inet librefi captive_mangle iifname "{}" meta mark set 99"#, lan_iface), false),

        (r#"nft add chain inet librefi captive_nat { type nat hook prerouting priority -100 \\; }"#.to_string(), false),
        (format!(r#"nft add rule inet librefi captive_nat iifname "{}" udp dport 53 dnat ip to "{}:{}""#, lan_iface, portal_ip, portal_dns_port), false),
        (format!(r#"nft add rule inet librefi captive_nat iifname "{}" tcp dport 53 dnat ip to "{}:{}""#, lan_iface, portal_ip, portal_dns_port), false),
        (format!(r#"nft add rule inet librefi captive_nat iifname "{}" meta mark 99 tcp dport 80 dnat ip to "{}""#, lan_iface, portal_ip), false),

        (r#"nft add chain inet librefi captive_forward { type filter hook forward priority 0 \\; }"#.to_string(), false),
        (format!(r#"nft add rule inet librefi captive_forward iifname "{}" meta mark 99 drop"#, lan_iface), false),
        (format!(r#"nft add rule inet librefi captive_forward iifname "{}" ct state established,related accept"#, lan_iface), false),

        (r#"nft add chain inet librefi captive_mangle_post { type filter hook postrouting priority -150 \\; }"#.to_string(), false),
        (format!(r#"nft add rule inet librefi captive_mangle_post oifname "{}" ip ttl set 1"#, lan_iface), false),

        (r#"nft add chain inet librefi captive_nat_post { type nat hook postrouting priority 100 \\; }"#.to_string(), false),
    ];

    // Vendo DNS is redirected only when the manually configured OpenWrt
    // logical interface exists. The interface's DNS service must listen on
    // 10.40.0.1:5353 as documented in the mini-PC setup guide.
    if let Some(vendo_device) = resolve_optional_interface_device("vendo") {
        commands.push((
            format!(r#"nft add rule inet librefi captive_nat iifname "{}" udp dport 53 dnat ip to "10.40.0.1:5353" comment "librefi-vendo-dns-udp""#, vendo_device),
            false,
        ));
        commands.push((
            format!(r#"nft add rule inet librefi captive_nat iifname "{}" tcp dport 53 dnat ip to "10.40.0.1:5353" comment "librefi-vendo-dns-tcp""#, vendo_device),
            false,
        ));
    }

    for wan_iface in wan_ifaces {
        commands.push((
            format!(r#"nft add rule inet librefi captive_nat_post oifname "{}" masquerade"#, wan_iface),
            false,
        ));
    }

    for (command, ignore_errors) in commands {
        run_sh_cmd(&command, ignore_errors)?;
    }
    Ok(())
}

fn resolve_optional_interface_device(logical_iface: &str) -> Option<String> {
    let output = Command::new("ubus")
        .args(["call", &format!("network.interface.{logical_iface}"), "status"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    ["l3_device", "device"].iter()
        .filter_map(|key| value.get(*key).and_then(serde_json::Value::as_str))
        .find(|device| valid_linux_interface_name(device) && interface_exists(device))
        .map(str::to_string)
}

#[cfg(test)]
mod runtime_tests {
    use super::{valid_linux_interface_name};

    #[test]
    fn interface_names_are_strictly_validated() {
        assert!(valid_linux_interface_name("br-lan"));
        assert!(valid_linux_interface_name("br-lan.30"));
        assert!(!valid_linux_interface_name("br-lan;reboot"));
        assert!(!valid_linux_interface_name("interface-name-that-is-too-long"));
    }
}

pub fn allow_mac(mac: &str) {
    let db = crate::utils::db::get_db();
    let mut timeout = None;

    if let Ok(read_txn) = db.begin_read() {
        if let Ok(table) = read_txn.open_table(crate::utils::db::USERS_TABLE) {
            if let Ok(Some(value)) = table.get(mac) {
                if let Ok(user) = serde_json::from_str::<crate::utils::db::User>(value.value()) {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_secs() as u32;

                    if user.paused || user.expires_on <= now {
                        return;
                    }
                    timeout = Some(user.expires_on - now);
                }
            }
        }
    }

    let Some(t) = timeout else {
        return;
    };

    let cmd = format!(
        "nft add element inet librefi allowed_macs {{ {} timeout {}s }}",
        mac, t
    );
    let _ = run_sh_cmd(&cmd, true);
}

pub fn authorize_active_users() {
    let db = get_db();
    let read_txn = match db.begin_read() {
        Ok(txn) => txn,
        Err(e) => {
            crate::debug_eprintln!("Failed to begin read transaction: {}", e);
            return;
        }
    };

    let table = match read_txn.open_table(USERS_TABLE) {
        Ok(t) => t,
        Err(_) => return, // Table might not exist yet
    };

    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs() as u32;

    for item in table.iter().unwrap() {
        if let Ok((key, value)) = item {
            let mac = key.value();
            if let Ok(user) = serde_json::from_str::<User>(value.value()) {
                if !user.paused && user.expires_on > now {
                    allow_mac(mac);
                    crate::debug_println!("Restored active session for MAC: {}", mac);
                }
            }
        }
    }
}

pub fn restore_qos_settings() {
    let db = get_db();
    let read_txn = match db.begin_read() {
        Ok(txn) => txn,
        Err(_) => return,
    };

    let table = match read_txn.open_table(CONFIG_TABLE) {
        Ok(t) => t,
        Err(_) => return,
    };

    if let Ok(Some(value)) = table.get("qos") {
        if let Ok(payload) =
            serde_json::from_str::<crate::routes::admin::qos::QosPayload>(value.value())
        {
            if let Err(e) = crate::routes::admin::qos::apply_qos(&payload) {
                crate::debug_eprintln!("Failed to restore QoS on boot: {}", e);
            } else {
                crate::debug_println!("QoS settings restored successfully.");
            }
        } else {
            crate::debug_println!("-> Found 'qos' key but failed to parse JSON payload");
        }
    } else {
        crate::debug_println!("-> No saved QoS settings found in database. Skipping restoration.");
    }
}
