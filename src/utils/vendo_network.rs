use crate::utils::db::{CONFIG_TABLE, get_db};
use redb::ReadableDatabase;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

const CONFIG_KEY: &str = "vendo_network";
const VLAN_DEVICE: &str = "vlan40";
const VENDO_IFACE: &str = "vendo";
const VENDO_GATEWAY: &str = "10.40.0.1";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VendoNetworkConfig {
    pub parent_iface: String,
}

impl Default for VendoNetworkConfig {
    fn default() -> Self {
        Self { parent_iface: String::new() }
    }
}

fn command_output(program: &str, args: &[&str]) -> Result<Output, String> {
    Command::new(program).args(args).output()
        .map_err(|error| format!("Unable to run {program}: {error}"))
}

fn uci_get(key: &str) -> Result<Option<String>, String> {
    let output = command_output("uci", &["-q", "get", key])?;
    if output.status.success() {
        Ok(Some(String::from_utf8_lossy(&output.stdout).trim().to_string()))
    } else {
        Ok(None)
    }
}

fn run_script(script: &str) -> Result<(), String> {
    let output = command_output("sh", &["-c", script])?;
    if !output.status.success() {
        return Err(format!("Vendo VLAN apply command failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(())
}

fn valid_iface_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 15
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

/// Resolve the selected physical trunk to its bridge master when OpenWrt
/// has already enslaved it to a bridge (the common x86 br-lan layout).
/// VLAN upper devices must be created on the bridge in that case, not on
/// the enslaved physical port.
pub fn resolve_vlan_parent(physical_iface: &str) -> Result<String, String> {
    if !valid_iface_name(physical_iface)
        || !physical_interfaces().contains(&physical_iface.to_string())
        || !Path::new(&format!("/sys/class/net/{physical_iface}/device")).exists()
    {
        return Err("The selected VLAN trunk is not a detected physical Ethernet interface.".to_string());
    }

    let master_path_string = format!("/sys/class/net/{physical_iface}/master");
    let master_path = Path::new(&master_path_string);
    if !master_path.exists() {
        return Ok(physical_iface.to_string());
    }

    let master = std::fs::read_link(master_path)
        .map_err(|error| format!("Unable to inspect the selected trunk's network master: {error}"))?;
    let master_name = master.file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "The selected trunk has an invalid network master.".to_string())?;
    if !valid_iface_name(master_name)
        || !Path::new(&format!("/sys/class/net/{master_name}/bridge")).exists()
    {
        return Err(format!("The selected physical trunk is attached to {master_name}, which is not a Linux bridge. Refusing to create VLANs on an ambiguous parent."));
    }

    // 802.1Q VLAN uppers on a bridge are not sufficient when bridge VLAN
    // filtering is enabled: the bridge also needs explicit bridge-vlan
    // membership for each tagged VLAN. LibreFi does not manage those bridge
    // membership entries yet, so fail closed rather than applying a partial
    // trunk configuration that may silently drop tagged traffic.
    let filtering_path = format!("/sys/class/net/{master_name}/bridge/vlan_filtering");
    let filtering = std::fs::read_to_string(&filtering_path)
        .map_err(|error| format!("Unable to inspect VLAN filtering on bridge {master_name}: {error}"))?;
    match filtering.trim() {
        "0" => {}
        "1" => return Err(format!("Bridge {master_name} has VLAN filtering enabled. LibreFi currently requires bridge VLAN filtering to be disabled for its 802.1Q trunk setup; no VLAN changes were applied. Disable bridge VLAN filtering or use a supported bridge-VLAN configuration before applying.")),
        value => return Err(format!("Bridge {master_name} reported an unexpected VLAN filtering value '{value}'; refusing to apply VLANs.")),
    }

    Ok(master_name.to_string())
}

pub fn physical_interfaces() -> Vec<String> {
    let mut interfaces = std::fs::read_dir("/sys/class/net")
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if name == "lo" || name.contains('.') || name.starts_with("br")
                || name.starts_with("wl") || name.starts_with("phy")
                || entry.path().join("wireless").exists()
                || name.starts_with("docker") || name.starts_with("veth")
                || name.starts_with("tun") || name.starts_with("tap")
                || !entry.path().join("device").exists()
            {
                return None;
            }
            valid_iface_name(&name).then_some(name)
        })
        .collect::<Vec<_>>();
    interfaces.sort();
    interfaces
}

pub fn load_config() -> VendoNetworkConfig {
    let db = get_db();
    let Ok(txn) = db.begin_read() else { return VendoNetworkConfig::default(); };
    let Ok(table) = txn.open_table(CONFIG_TABLE) else { return VendoNetworkConfig::default(); };
    table.get(CONFIG_KEY).ok().flatten()
        .and_then(|value| serde_json::from_str(value.value()).ok())
        .unwrap_or_default()
}

pub fn save_config(config: &VendoNetworkConfig) -> Result<(), String> {
    if !valid_iface_name(&config.parent_iface) || !physical_interfaces().contains(&config.parent_iface) {
        return Err("Select a detected physical Ethernet interface for the Vendo VLAN trunk.".to_string());
    }
    let json = serde_json::to_string(config).map_err(|error| error.to_string())?;
    let db = get_db();
    let txn = db.begin_write().map_err(|error| error.to_string())?;
    {
        let mut table = txn.open_table(CONFIG_TABLE).map_err(|error| error.to_string())?;
        table.insert(CONFIG_KEY, json.as_str()).map_err(|error| error.to_string())?;
    }
    txn.commit().map_err(|error| error.to_string())
}

fn verify_or_allow_section(section: &str, section_type: &str, expected: &[(&str, &str)]) -> Result<(), String> {
    let Some(actual_type) = uci_get(&format!("network.{section}"))? else { return Ok(()); };
    if actual_type != section_type {
        return Err(format!("Existing network.{section} is a {actual_type} section, expected {section_type}; it was left unchanged."));
    }
    for (field, value) in expected {
        let key = format!("network.{section}.{field}");
        if uci_get(&key)?.as_deref() != Some(*value) {
            return Err(format!("Existing OpenWrt section {section} does not match required VLAN 40 setting {field}={value}; left unchanged."));
        }
    }
    Ok(())
}

/// Explicitly provisions only VLAN 40. It does not touch the switch, WAN VLANs,
/// customer VLAN 30, or any pre-existing unrelated UCI section.
pub fn apply_vendo_vlan() -> Result<(), String> {
    let config = load_config();
    let physical_parent = config.parent_iface;
    let parent = resolve_vlan_parent(&physical_parent)?;
    let vlan_link_exists = command_output("ip", &["link", "show", "dev", VLAN_DEVICE])
        .is_ok_and(|output| output.status.success());
    let vlan_uci_exists = uci_get("network.librefi_vendo_vlan40")?.is_some();
    if vlan_link_exists && !vlan_uci_exists {
        return Err("A Linux interface named vlan40 already exists but is not managed by LibreFi's saved VLAN configuration. It was left untouched; inspect it before applying.".to_string());
    }

    // Never overwrite a pre-existing interface/device that does not match the
    // VLAN 40 definition LibreFi expects.
    verify_or_allow_section("librefi_vendo_vlan40", "device", &[
        ("name", VLAN_DEVICE), ("type", "8021q"), ("ifname", &parent), ("vid", "40")
    ])?;
    verify_or_allow_section("vendo", "interface", &[
        ("proto", "static"), ("device", VLAN_DEVICE), ("ipaddr", VENDO_GATEWAY), ("netmask", "255.255.255.0")
    ])?;
    if let Some(section_type) = uci_get("dhcp.vendo")? {
        if section_type != "dhcp" {
            return Err(format!("Existing dhcp.vendo is a {section_type} section, expected dhcp; it was left unchanged."));
        }
        for (key, expected) in [("dhcp.vendo.interface", VENDO_IFACE), ("dhcp.vendo.networkid", "vendo"), ("dhcp.vendo.start", "100"), ("dhcp.vendo.limit", "150")] {
            if uci_get(key)?.as_deref() != Some(expected) { return Err(format!("Existing {key} must be {expected}; left unchanged.")); }
        }
    }
    if let Some(section_type) = uci_get("firewall.librefi_vendo_zone")? {
        if section_type != "zone" {
            return Err(format!("Existing firewall.librefi_vendo_zone is a {section_type} section, expected zone; it was left unchanged."));
        }
        for (key, expected) in [("firewall.librefi_vendo_zone.name", "vendo"), ("firewall.librefi_vendo_zone.network", "vendo"), ("firewall.librefi_vendo_zone.input", "REJECT"), ("firewall.librefi_vendo_zone.output", "ACCEPT"), ("firewall.librefi_vendo_zone.forward", "REJECT")] {
            if uci_get(key)?.as_deref() != Some(expected) { return Err(format!("Existing {key} does not match isolated Vendo firewall zone; left unchanged.")); }
        }
    }

    let snapshot_dir = format!(
        "/tmp/librefi-vendo-vlan-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()
    );
    let backup_script = format!(r#"
        set -e
        mkdir -p '{snapshot_dir}'
        for name in network dhcp firewall; do
            [ ! -f "/etc/config/$name" ] || cp -p "/etc/config/$name" '{snapshot_dir}/'$name
        done
        nft list table inet librefi > '{snapshot_dir}/librefi.nft'
    "#);
    run_script(&backup_script).map_err(|error| format!("Could not back up current network configuration; no changes were made. {error}"))?;

    let apply_script = format!(r#"
        set -e
        if ! uci -q get network.librefi_vendo_vlan40 >/dev/null; then
            uci set network.librefi_vendo_vlan40=device
            uci set network.librefi_vendo_vlan40.name='{VLAN_DEVICE}'
            uci set network.librefi_vendo_vlan40.type='8021q'
            uci set network.librefi_vendo_vlan40.ifname='{parent}'
            uci set network.librefi_vendo_vlan40.vid='40'
        fi
        if ! uci -q get network.vendo >/dev/null; then
            uci set network.vendo=interface
            uci set network.vendo.proto='static'
            uci set network.vendo.device='{VLAN_DEVICE}'
            uci set network.vendo.ipaddr='{VENDO_GATEWAY}'
            uci set network.vendo.netmask='255.255.255.0'
        fi
        if ! uci -q get dhcp.vendo >/dev/null; then
            uci set dhcp.vendo=dhcp
            uci set dhcp.vendo.interface='vendo'
            uci set dhcp.vendo.networkid='vendo'
            uci set dhcp.vendo.start='100'
            uci set dhcp.vendo.limit='150'
            uci set dhcp.vendo.leasetime='12h'
        fi
        if ! uci -q show dhcp.vendo | grep -Fq '3,{VENDO_GATEWAY}'; then
            uci add_list dhcp.vendo.dhcp_option='3,{VENDO_GATEWAY}'
        fi
        if ! uci -q show dhcp.vendo | grep -Fq '6,{VENDO_GATEWAY}'; then
            uci add_list dhcp.vendo.dhcp_option='6,{VENDO_GATEWAY}'
        fi

        if uci -q show firewall | grep -F "name='vendo'" | grep -vF "firewall.librefi_vendo_zone.name='vendo'" >/dev/null; then
            echo "Another firewall zone is already named vendo; refusing to create a duplicate zone." >&2
            exit 1
        fi
        if ! uci -q get firewall.librefi_vendo_zone >/dev/null; then
            uci set firewall.librefi_vendo_zone=zone
            uci set firewall.librefi_vendo_zone.name='vendo'
            uci add_list firewall.librefi_vendo_zone.network='vendo'
            uci set firewall.librefi_vendo_zone.input='REJECT'
            uci set firewall.librefi_vendo_zone.output='ACCEPT'
            uci set firewall.librefi_vendo_zone.forward='REJECT'
        fi

        ensure_value() {{
            actual=$(uci -q get "$1" 2>/dev/null || true)
            if [ "$actual" != "$2" ]; then echo "Existing $1 does not match expected value; refusing to overwrite." >&2; exit 1; fi
        }}
        ensure_rule() {{
            section="$1"; rule_name="$2"; proto="$3"; port="$4"
            if ! uci -q get "firewall.$section" >/dev/null; then
                uci set "firewall.$section=rule"
                uci set "firewall.$section.name=$rule_name"
                uci set "firewall.$section.src=vendo"
                uci set "firewall.$section.proto=$proto"
                uci set "firewall.$section.dest_port=$port"
                uci set "firewall.$section.target=ACCEPT"
            else
                ensure_value "firewall.$section" rule
                ensure_value "firewall.$section.name" "$rule_name"
                ensure_value "firewall.$section.src" vendo
                ensure_value "firewall.$section.proto" "$proto"
                ensure_value "firewall.$section.dest_port" "$port"
                ensure_value "firewall.$section.target" ACCEPT
            fi
        }}
        ensure_rule librefi_vendo_dhcp LibreFi-Vendo-DHCP udp 67
        ensure_rule librefi_vendo_dns_udp LibreFi-Vendo-DNS-udp udp 5353
        ensure_rule librefi_vendo_dns_tcp LibreFi-Vendo-DNS-tcp tcp 5353
        ensure_rule librefi_vendo_http LibreFi-Vendo-HTTP tcp 80

        uci commit network
        uci commit dhcp
        uci commit firewall
        /etc/init.d/network reload
        /etc/init.d/firewall reload
        /etc/init.d/dnsmasq restart

        # DNS requests from VLAN 40 are redirected only to LibreFi's local resolver.
        nft list chain inet librefi captive_nat >/dev/null
        if ! nft list chain inet librefi captive_nat | grep -q 'librefi-vendo-dns-udp'; then
            nft add rule inet librefi captive_nat iifname '{VLAN_DEVICE}' udp dport 53 dnat ip to '{VENDO_GATEWAY}:5353' comment '"librefi-vendo-dns-udp"'
        fi
        if ! nft list chain inet librefi captive_nat | grep -q 'librefi-vendo-dns-tcp'; then
            nft add rule inet librefi captive_nat iifname '{VLAN_DEVICE}' tcp dport 53 dnat ip to '{VENDO_GATEWAY}:5353' comment '"librefi-vendo-dns-tcp"'
        fi
    "#);

    match run_script(&apply_script) {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&snapshot_dir);
            Ok(())
        }
        Err(apply_error) => {
            let rollback = format!(r#"
                set -e
                for name in network dhcp firewall; do
                    if [ -f '{snapshot_dir}/'$name ]; then cp -p '{snapshot_dir}/'$name "/etc/config/$name"; fi
                done
                /etc/init.d/network reload
                /etc/init.d/firewall reload
                /etc/init.d/dnsmasq restart
                nft delete table inet librefi 2>/dev/null || true
                nft -f '{snapshot_dir}/librefi.nft'
            "#);
            let rollback_result = run_script(&rollback);
            let _ = std::fs::remove_dir_all(&snapshot_dir);
            match rollback_result {
                Ok(()) => Err(format!("VLAN 40 apply failed; previous network, DHCP, firewall and LibreFi nftables configuration was restored. {apply_error}")),
                Err(error) => Err(format!("VLAN 40 apply failed: {apply_error}. AUTOMATIC ROLLBACK FAILED: {error}")),
            }
        }
    }
}

pub fn network_status() -> serde_json::Value {
    let config = load_config();
    let interface_status = command_output("ubus", &["call", "network.interface.vendo", "status"])
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok());
    serde_json::json!({
        "physical_interfaces": physical_interfaces(),
        "parent_iface": config.parent_iface,
        "vlan_parent_iface": resolve_vlan_parent(&config.parent_iface).ok(),
        "configured": uci_get("network.vendo").ok().flatten().is_some(),
        "interface_up": interface_status.as_ref().and_then(|value| value.get("up")).and_then(serde_json::Value::as_bool).unwrap_or(false),
        "gateway": VENDO_GATEWAY,
        "vlan_id": 40
    })
}

#[cfg(test)]
mod tests {
    use super::{valid_iface_name, VENDO_GATEWAY, VLAN_DEVICE};

    #[test]
    fn validates_interface_names() {
        assert!(valid_iface_name("enp2s0"));
        assert!(!valid_iface_name("eth0;reboot"));
        assert!(!valid_iface_name("this-interface-name-is-too-long"));
    }

    #[test]
    fn vendo_vlan_defaults_are_stable() {
        assert_eq!(VENDO_GATEWAY, "10.40.0.1");
        assert_eq!(VLAN_DEVICE, "vlan40");
    }
}
