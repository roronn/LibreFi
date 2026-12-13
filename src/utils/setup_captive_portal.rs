use crate::utils::cmds::has_command;
use crate::utils::db::{CONFIG_TABLE, USERS_TABLE, User, get_db};
use crate::utils::network_config::{calculate_dhcp_pool_with_limit, load_network_config};
use redb::{ReadableDatabase, ReadableTable};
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
            stdout
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim()
                .to_string()
        };

        if !candidate.is_empty() && candidate != lan_iface && interface_exists(&candidate) {
            return Ok(candidate);
        }
    }

    if let Ok(output) = Command::new("sh")
        .arg("-c")
        .arg("ip -4 route show default 2>/dev/null | awk 'NR==1 {for (i=1; i<=NF; i++) if ($i==\"dev\") {print $(i+1); exit}}'")
        .output()
    {
        let candidate = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !candidate.is_empty() && candidate != lan_iface && interface_exists(&candidate) {
            return Ok(candidate);
        }
    }

    Err("Unable to detect a WAN interface distinct from the configured LAN. Set the WAN interface explicitly in Admin > Settings.".to_string())
}

fn interface_exists(name: &str) -> bool {
    Command::new("ip")
        .args(["link", "show", "dev", name])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

pub fn run_sh_cmd(cmd: &str, ignore_errors: bool) -> Result<(), String> {
    let output = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .output()
        .map_err(|e| format!("Failed to execute command '{}': {}", cmd, e))?;

    if !output.status.success() && !ignore_errors {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Command '{}' failed with status {}:\n{}",
            cmd, output.status, err
        ));
    }

    if output.status.success() {
        crate::debug_println!("Successfully executed: {}", cmd);
    }

    Ok(())
}

pub fn setup_captive_portal(
    lan_iface: &str,
    wan_ifaces: &[String],
    portal_ip: &str,
    lan_netmask: &str,
    portal_dns_port: &str,
    upstream_dns: &[String],
) -> Result<(), String> {
    // Keep a boot-time snapshot so a partial UCI/nftables change is not left behind
    // when a later step fails. The snapshot lives in /tmp and is removed on success.
    let snapshot_dir = format!(
        "/tmp/librefi-network-rollback-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let snapshot_script = format!(
        r#"
        set -e
        mkdir -p '{0}/config'
        for name in network dhcp firewall uhttpd; do
            if [ -f "/etc/config/$name" ]; then
                cp -p "/etc/config/$name" '{0}/config/'"$name"
            fi
        done
        if [ -f /etc/sysupgrade.conf ]; then
            cp -p /etc/sysupgrade.conf '{0}/sysupgrade.conf'
        fi
        if nft list table inet librefi > '{0}/librefi.nft' 2>/dev/null; then
            echo present > '{0}/nft.present'
        fi
        "#,
        snapshot_dir
    );

    run_sh_cmd(&snapshot_script, false)?;

    let apply_result = setup_captive_portal_inner(
        lan_iface,
        wan_ifaces,
        portal_ip,
        lan_netmask,
        portal_dns_port,
        upstream_dns,
    );

    match apply_result {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&snapshot_dir);
            Ok(())
        }
        Err(apply_error) => {
            let rollback_script = format!(
                r#"
                set -e
                for name in network dhcp firewall uhttpd; do
                    if [ -f '{0}/config/'"$name" ]; then
                        cp -p '{0}/config/'"$name" "/etc/config/$name"
                    else
                        rm -f "/etc/config/$name"
                    fi
                done
                if [ -f '{0}/sysupgrade.conf' ]; then
                    cp -p '{0}/sysupgrade.conf' /etc/sysupgrade.conf
                else
                    rm -f /etc/sysupgrade.conf
                fi

                rollback_errors=""
                /etc/init.d/network reload || rollback_errors="$rollback_errors network"
                /etc/init.d/firewall reload || rollback_errors="$rollback_errors firewall"
                /etc/init.d/dnsmasq restart || rollback_errors="$rollback_errors dnsmasq"
                if [ -x /etc/init.d/uhttpd ]; then
                    /etc/init.d/uhttpd restart || rollback_errors="$rollback_errors uhttpd"
                fi

                nft delete table inet librefi 2>/dev/null || true
                if [ -f '{0}/nft.present' ]; then
                    nft -f '{0}/librefi.nft' || rollback_errors="$rollback_errors nftables"
                fi

                if [ -n "$rollback_errors" ]; then
                    echo "Rollback could not fully restore:$rollback_errors" >&2
                    exit 1
                fi
                "#,
                snapshot_dir
            );

            let rollback_result = run_sh_cmd(&rollback_script, false);
            let _ = std::fs::remove_dir_all(&snapshot_dir);

            match rollback_result {
                Ok(()) => Err(format!(
                    "Network setup failed; previous UCI and LibreFi nftables configuration was restored. Original error: {}",
                    apply_error
                )),
                Err(rollback_error) => Err(format!(
                    "Network setup failed: {}. AUTOMATIC ROLLBACK ALSO FAILED: {}. Check OpenWrt network, firewall, dnsmasq, uhttpd and nftables configuration before relying on this router.",
                    apply_error, rollback_error
                )),
            }
        }
    }
}

fn setup_captive_portal_inner(
    lan_iface: &str,
    wan_ifaces: &[String],
    portal_ip: &str,
    lan_netmask: &str,
    portal_dns_port: &str,
    upstream_dns: &[String],
) -> Result<(), String> {
    if !interface_exists(lan_iface) {
        return Err(format!(
            "Configured LAN interface '{}' does not exist",
            lan_iface
        ));
    }
    if wan_ifaces.is_empty() {
        return Err("At least one WAN device is required for captive-portal NAT.".to_string());
    }
    for wan_iface in wan_ifaces {
        if !valid_linux_interface_name(wan_iface) || wan_iface == lan_iface {
            return Err(format!("Invalid or conflicting WAN device: '{wan_iface}'"));
        }
        if !interface_exists(wan_iface) {
            return Err(format!(
                "Configured WAN device '{}' does not exist",
                wan_iface
            ));
        }
    }
    if !has_command("nft") {
        return Err(
            "nftables is not supported on this router; captive portal was not configured"
                .to_string(),
        );
    }

    let max_dhcp_clients = load_network_config().max_dhcp_clients;
    let (dhcp_start, dhcp_limit) =
        calculate_dhcp_pool_with_limit(portal_ip, lan_netmask, max_dhcp_clients)?;
    let upstream_dns_commands = upstream_dns
        .iter()
        .map(|dns| format!("uci add_list dhcp.@dnsmasq[0].server='{}'", dns))
        .collect::<Vec<_>>()
        .join("\n");
    let sysupgrade_script = r#"
        set -e
        if ! grep -q '/etc/librefi/data.redb' /etc/sysupgrade.conf 2>/dev/null; then
            echo '/etc/librefi/data.redb' >> /etc/sysupgrade.conf
        fi
    "#;
    run_sh_cmd(sysupgrade_script, false)?;
    let lan_ip_script = format!(
        r#"
        set -e
        current_ip=$(uci -q get network.lan.ipaddr)
        current_mask=$(uci -q get network.lan.netmask)

        if [ "$current_ip" != "{0}" ] || [ "$current_mask" != "{1}" ]; then
            uci set network.lan.ipaddr='{0}'
            uci set network.lan.netmask='{1}'
            uci commit network
            /etc/init.d/network reload
        fi
        "#,
        portal_ip, lan_netmask
    );
    run_sh_cmd(&lan_ip_script, false)?;

    // Keep LibreFi on port 80 and move OpenWrt LuCI's HTTP listener to 8081.
    // Only change uhttpd when LuCI/uhttpd is installed and the listener is not
    // already configured, avoiding an unnecessary restart on every boot.
    let luci_http_script = r#"
        set -e
        if uci -q get uhttpd.main >/dev/null 2>&1; then
            current=$(uci -q show uhttpd.main.listen_http 2>/dev/null || true)
            if ! echo "$current" | grep -q "listen_http='0.0.0.0:8081'" ||
               ! echo "$current" | grep -Fq "listen_http='[::]:8081'"; then
                uci -q delete uhttpd.main.listen_http || true
                uci add_list uhttpd.main.listen_http='0.0.0.0:8081'
                uci add_list uhttpd.main.listen_http='[::]:8081'
                uci commit uhttpd
                /etc/init.d/uhttpd restart
            fi
        fi
    "#;
    run_sh_cmd(luci_http_script, false)?;

    let firewall_script = r#"
        set -e
        needs_reload=0

        # Remove unsafe legacy rules. Keep OpenWrt's normal trusted-LAN policy.
        for rule_name in Allow-LibreFi-Admin-WAN Allow-SSH-WAN Drop-SSH-LAN; do
            for section in $(uci -q show firewall | sed -n "/\\.name='$rule_name'/s/^firewall\\.\\([^\\.]*\\)\\.name=.*/\\1/p"); do
                uci -q delete "firewall.$section"
                needs_reload=1
            done
        done

        if [ "$needs_reload" -eq 1 ]; then
            uci commit firewall || exit 1
            /etc/init.d/firewall reload || exit 1
        fi
    "#;
    run_sh_cmd(firewall_script, false)?;

    let dnsmasq_script = format!(
        r#"
        set -e
        uci -q delete dhcp.lan.dhcp_option || true
        uci add_list dhcp.lan.dhcp_option='6,{1}'
        uci set dhcp.lan.start='{3}'
        uci set dhcp.lan.limit='{4}'
        uci set dhcp.@dnsmasq[0].port='{0}'
        uci set dhcp.@dnsmasq[0].noresolv='1'
        uci -q delete dhcp.@dnsmasq[0].server || true
        {2}
        uci -q delete dhcp.@dnsmasq[0].address || true

        # Google / Android
        uci add_list dhcp.@dnsmasq[0].address='/connectivitycheck.gstatic.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/connectivitycheck.android.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/clients1.google.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/clients3.google.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/clients4.google.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/play.googleapis.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/developers.google.cn/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/g.cn/{1}'

        # Apple / iOS / macOS
        uci add_list dhcp.@dnsmasq[0].address='/captive.apple.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/www.apple.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/www.appleiphonecell.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/www.airport.us/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/www.itools.info/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/www.ibook.info/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/www.thinkdifferent.us/{1}'

        # Microsoft / Windows
        uci add_list dhcp.@dnsmasq[0].address='/msftconnecttest.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/www.msftconnecttest.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/ipv6.msftconnecttest.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/www.msftncsi.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/ipv6.msftncsi.com/{1}'

        # Firefox / Mozilla
        uci add_list dhcp.@dnsmasq[0].address='/detectportal.firefox.com/{1}'

        # Other OEM (Xiaomi, Huawei, Oppo, Vivo, Samsung)
        uci add_list dhcp.@dnsmasq[0].address='/connect.rom.miui.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/connectivitycheck.platform.hicloud.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/connectivitycheck.oppomobile.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/wifi.vivo.com.cn/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/conn1.samsung.com/{1}'
        uci add_list dhcp.@dnsmasq[0].address='/conn2.samsung.com/{1}'

        uci commit dhcp || exit 1
        /etc/init.d/dnsmasq restart || exit 1
        "#,
        portal_dns_port, portal_ip, upstream_dns_commands, dhcp_start, dhcp_limit
    );
    run_sh_cmd(&dnsmasq_script, false)?;

    let mut commands = vec![
        ("nft add table inet librefi".to_string(), true),
        ("nft delete chain inet librefi captive_mangle".to_string(), true),
        ("nft delete chain inet librefi captive_nat".to_string(), true),
        ("nft delete chain inet librefi captive_forward".to_string(), true),
        ("nft delete chain inet librefi captive_mangle_post".to_string(), true),
        ("nft delete chain inet librefi captive_nat_post".to_string(), true),
        (r#"nft add set inet librefi allowed_macs { type ether_addr\; flags timeout\; }"#.to_string(), true),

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
        (format!(r#"nft add rule inet librefi captive_mangle_post oifname "{}" ip ttl set 1"#, lan_iface), false),

        (r#"nft add chain inet librefi captive_nat_post { type nat hook postrouting priority 100 \; }"#.to_string(), false),

    ];

    // setup_captive_portal recreates the LibreFi NAT chains on every startup.
    // Re-add the Vendo VLAN DNS redirect here whenever VLAN 40 is configured,
    // otherwise a service restart would silently remove the redirect installed
    // by the explicit VLAN 40 apply action.
    let vendo_vlan_configured = Command::new("uci")
        .args(["-q", "get", "network.vendo.device"])
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).trim() == "vlan40"
        });
    if vendo_vlan_configured {
        commands.push((
            r#"nft add rule inet librefi captive_nat iifname "vlan40" udp dport 53 dnat ip to "10.40.0.1:5353" comment "librefi-vendo-dns-udp""#.to_string(),
            false,
        ));
        commands.push((
            r#"nft add rule inet librefi captive_nat iifname "vlan40" tcp dport 53 dnat ip to "10.40.0.1:5353" comment "librefi-vendo-dns-tcp""#.to_string(),
            false,
        ));
    }

    // mwan3 selects the egress WAN; this table must NAT each possible WAN device.
    for wan_iface in wan_ifaces {
        commands.push((
            format!(r#"nft add rule inet librefi captive_nat_post oifname "{}" masquerade"#, wan_iface),
            false,
        ));
    }

    for (cmd, ignore_err) in commands {
        if let Err(e) = run_sh_cmd(&cmd, ignore_err) {
            crate::debug_eprintln!("Captive portal setup error: {}", e);
            return Err(e);
        }
    }

    Ok(())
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
