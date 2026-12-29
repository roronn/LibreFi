use crate::utils::db::{CONFIG_TABLE, USERS_TABLE, User, get_db};
use crate::utils::vendo_network::VENDO_GATEWAY;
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

/// Apply a group of LibreFi nftables set changes as one kernel transaction.
/// Commands are passed directly to nft over stdin (never through a shell).
pub fn run_nft_batch(commands: &[String]) -> Result<(), String> {
    if commands.is_empty() {
        return Ok(());
    }

    use std::io::Write;
    use std::process::Stdio;

    let script = format!("{}\n", commands.join("\n"));
    let mut child = Command::new("nft")
        .args(["-exist", "-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Failed to start atomic nftables transaction: {error}"))?;

    let write_result = {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Could not open nftables transaction input".to_string())?;
        stdin.write_all(script.as_bytes())
    };
    let output = child
        .wait_with_output()
        .map_err(|error| format!("Failed to wait for nftables transaction: {error}"))?;
    write_result.map_err(|error| format!("Failed to send nftables transaction: {error}"))?;

    if !output.status.success() {
        return Err(format!(
            "Atomic nftables transaction failed with status {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    Ok(())
}

/// Install only LibreFi's runtime captive-portal redirect and access-control rules.
/// OpenWrt network, DHCP, DNS, firewall/NAT, LuCI and mwan3 configuration
/// must be provisioned manually and are never rewritten by this function.
pub fn setup_captive_portal(
    lan_iface: &str,
    portal_ip: &str,
    portal_dns_port: u16,
) -> Result<(), String> {
    if !valid_linux_interface_name(lan_iface) || !interface_exists(lan_iface) {
        return Err(format!(
            "Configured customer LAN interface '{lan_iface}' does not exist."
        ));
    }
    let portal_ip: Ipv4Addr = portal_ip
        .parse()
        .map_err(|_| "Portal IP must be a valid IPv4 address.".to_string())?;
    if portal_dns_port == 0 {
        return Err("Captive DNS port must be between 1 and 65535.".to_string());
    }
    if !Command::new("nft")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        return Err("nftables is unavailable. Install the OpenWrt nftables package before starting LibreFi.".to_string());
    }

    // Snapshot only LibreFi's own runtime nftables table. No OpenWrt UCI
    // configuration files or services are modified.
    let snapshot_dir = format!(
        "/tmp/librefi-nft-rollback-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let snapshot = format!(
        r#"
        set -e
        mkdir -p '{snapshot_dir}'
        if nft list table inet librefi > '{snapshot_dir}/librefi.nft' 2>/dev/null; then
            echo present > '{snapshot_dir}/present'
        fi
    "#
    );
    run_sh_cmd(&snapshot, false)?;

    match setup_captive_portal_inner(lan_iface, &portal_ip.to_string(), portal_dns_port) {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&snapshot_dir);
            Ok(())
        }
        Err(error) => {
            let rollback = format!(
                r#"
                set -e
                nft delete table inet librefi 2>/dev/null || true
                if [ -f '{snapshot_dir}/present' ]; then
                    nft -f '{snapshot_dir}/librefi.nft'
                fi
            "#
            );
            let rollback_result = run_sh_cmd(&rollback, false);
            let _ = std::fs::remove_dir_all(&snapshot_dir);
            match rollback_result {
                Ok(()) => Err(format!(
                    "Captive-portal runtime rules failed; the previous LibreFi nftables table was restored. {error}"
                )),
                Err(rollback_error) => Err(format!(
                    "Captive-portal runtime rules failed: {error}. AUTOMATIC NFTABLES ROLLBACK FAILED: {rollback_error}"
                )),
            }
        }
    }
}

fn setup_captive_portal_inner(
    lan_iface: &str,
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
        (r#"nft add set inet librefi allowed_macs { type ether_addr\; flags timeout\; }"#.to_string(), false),

        (r#"nft add chain inet librefi captive_mangle { type filter hook prerouting priority -150 \; }"#.to_string(), false),
        (format!(r#"nft add rule inet librefi captive_mangle iifname "{}" ether saddr @allowed_macs return"#, lan_iface), false),
        (format!(r#"nft add rule inet librefi captive_mangle iifname "{}" meta mark set 99"#, lan_iface), false),

        (r#"nft add chain inet librefi captive_nat { type nat hook prerouting priority -100 \; }"#.to_string(), false),
        (format!(r#"nft add rule inet librefi captive_nat iifname "{}" udp dport 53 dnat ip to "{}:{}""#, lan_iface, portal_ip, portal_dns_port), false),
        (format!(r#"nft add rule inet librefi captive_nat iifname "{}" tcp dport 53 dnat ip to "{}:{}""#, lan_iface, portal_ip, portal_dns_port), false),
        (format!(r#"nft add rule inet librefi captive_nat iifname "{}" meta mark 99 tcp dport 80 dnat ip to "{}""#, lan_iface, portal_ip), false),

        (r#"nft add chain inet librefi captive_forward { type filter hook forward priority 0 \; }"#.to_string(), false),
        (format!(r#"nft add rule inet librefi captive_forward iifname "{}" meta mark 99 drop"#, lan_iface), false),
        (format!(r#"nft add rule inet librefi captive_forward iifname "{}" ct state established,related accept"#, lan_iface), false),

        (r#"nft add chain inet librefi captive_mangle_post { type filter hook postrouting priority -150 \; }"#.to_string(), false),
        // Set the last-hop limit on packets sent to customer devices. A phone
        // forwarding those packets to hotspot clients must decrement the
        // limit, causing the forwarded packets to expire instead of reaching
        // the tethered clients. Apply to both IP families.
        (format!(r#"nft add rule inet librefi captive_mangle_post oifname "{}" ip ttl set 1"#, lan_iface), false),
        (format!(r#"nft add rule inet librefi captive_mangle_post oifname "{}" ip6 hoplimit set 1"#, lan_iface), false),

    ];

    // Management DHCP advertises the router address as DNS. If dnsmasq is
    // configured on a non-standard port (for example 5353), redirect client
    // DNS requests arriving on the management interface to that listener.
    if portal_dns_port != 53 {
        let management_device = resolve_optional_interface_device("lan").ok_or_else(|| {
            "Management LAN interface could not be resolved for DNS redirection".to_string()
        })?;
        let management_ip = resolve_optional_interface_ipv4("lan").ok_or_else(|| {
            "Management LAN IPv4 address could not be resolved for DNS redirection".to_string()
        })?;
        for command in management_dns_redirect_commands(
            &management_device,
            &management_ip,
            lan_iface,
            portal_dns_port,
        ) {
            commands.push((command, false));
        }
    }

    // Vendo DNS is redirected only when the manually configured OpenWrt
    // logical interface exists. The interface's DNS service must listen on
    // 10.40.0.1 on the same configured DNS listener port.
    if let Some(vendo_device) = resolve_optional_interface_device("vendo") {
        commands.push((
            format!(r#"nft add rule inet librefi captive_nat iifname "{}" udp dport 53 dnat ip to "{}:{}" comment "librefi-vendo-dns-udp""#, vendo_device, VENDO_GATEWAY, portal_dns_port),
            false,
        ));
        commands.push((
            format!(r#"nft add rule inet librefi captive_nat iifname "{}" tcp dport 53 dnat ip to "{}:{}" comment "librefi-vendo-dns-tcp""#, vendo_device, VENDO_GATEWAY, portal_dns_port),
            false,
        ));
    }

    for (command, ignore_errors) in commands {
        run_sh_cmd(&command, ignore_errors)?;
    }
    Ok(())
}

fn management_dns_redirect_commands(
    management_device: &str,
    management_ip: &str,
    customer_device: &str,
    dns_port: u16,
) -> Vec<String> {
    if dns_port == 0
        || dns_port == 53
        || management_device == customer_device
        || !valid_linux_interface_name(management_device)
        || management_ip.parse::<std::net::Ipv4Addr>().is_err()
    {
        return Vec::new();
    }

    vec![
        format!(
            r#"nft add rule inet librefi captive_nat iifname "{}" udp dport 53 dnat ip to "{}:{}" comment "librefi-management-dns-udp""#,
            management_device, management_ip, dns_port
        ),
        format!(
            r#"nft add rule inet librefi captive_nat iifname "{}" tcp dport 53 dnat ip to "{}:{}" comment "librefi-management-dns-tcp""#,
            management_device, management_ip, dns_port
        ),
    ]
}

fn resolve_optional_interface_ipv4(logical_iface: &str) -> Option<String> {
    let output = Command::new("ubus")
        .args([
            "call",
            &format!("network.interface.{logical_iface}"),
            "status",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    value
        .get("ipv4-address")?
        .as_array()?
        .iter()
        .filter_map(|item| item.get("address").and_then(serde_json::Value::as_str))
        .find(|address| address.parse::<std::net::Ipv4Addr>().is_ok())
        .map(str::to_string)
}

fn resolve_optional_interface_device(logical_iface: &str) -> Option<String> {
    let output = Command::new("ubus")
        .args([
            "call",
            &format!("network.interface.{logical_iface}"),
            "status",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    ["l3_device", "device"]
        .iter()
        .filter_map(|key| value.get(*key).and_then(serde_json::Value::as_str))
        .find(|device| valid_linux_interface_name(device) && interface_exists(device))
        .map(str::to_string)
}

#[cfg(test)]
mod runtime_tests {
    use super::valid_linux_interface_name;

    #[test]
    fn management_dns_redirect_targets_router_dns_listener_only_when_needed() {
        let commands =
            super::management_dns_redirect_commands("br-lan", "192.168.1.1", "br-lan.30", 5353);
        assert_eq!(commands.len(), 2);
        assert!(commands[0].contains("udp dport 53 dnat ip to \"192.168.1.1:5353\""));
        assert!(commands[1].contains("tcp dport 53 dnat ip to \"192.168.1.1:5353\""));

        assert!(
            super::management_dns_redirect_commands("br-lan", "192.168.1.1", "br-lan.30", 53,)
                .is_empty()
        );
        assert!(
            super::management_dns_redirect_commands("br-lan.30", "192.168.1.1", "br-lan.30", 5353,)
                .is_empty()
        );
    }

    #[test]
    fn interface_names_are_strictly_validated() {
        assert!(valid_linux_interface_name("br-lan"));
        assert!(valid_linux_interface_name("br-lan.30"));
        assert!(!valid_linux_interface_name("br-lan;reboot"));
        assert!(!valid_linux_interface_name(
            "interface-name-that-is-too-long"
        ));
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
