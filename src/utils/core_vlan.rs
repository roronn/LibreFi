use crate::utils::db::get_db;
use redb::ReadableDatabase;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

const VLAN_IDS: [u16; 3] = [10, 20, 30];
const VLAN_DEVICES: [&str; 3] = ["vlan10", "vlan20", "vlan30"];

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
        return Err(format!("Core VLAN apply failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(())
}

fn valid_iface_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 15
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

fn selected_parent() -> Result<String, String> {
    let parent = crate::utils::vendo_network::load_config().parent_iface;
    if !valid_iface_name(&parent)
        || !crate::utils::vendo_network::physical_interfaces().contains(&parent)
        || !Path::new(&format!("/sys/class/net/{parent}/device")).exists()
    {
        return Err("Select and save the physical Ethernet trunk interface in Admin > Vendos before applying VLANs 10, 20 and 30.".to_string());
    }
    Ok(parent)
}

fn ensure_section_type(section: &str, expected: &str) -> Result<(), String> {
    if let Some(actual) = uci_get(&format!("network.{section}"))? {
        if actual != expected {
            return Err(format!("Existing network.{section} is a {actual} section, expected {expected}; it was left unchanged."));
        }
    }
    Ok(())
}

fn verify_vlan_device(section: &str, device: &str, parent: &str, vid: &str) -> Result<(), String> {
    ensure_section_type(section, "device")?;
    if uci_get(&format!("network.{section}"))?.is_some() {
        for (field, expected) in [("name", device), ("type", "8021q"), ("ifname", parent), ("vid", vid)] {
            if uci_get(&format!("network.{section}.{field}"))?.as_deref() != Some(expected) {
                return Err(format!("Existing network.{section} does not match VLAN {vid} ({field}={expected}); it was left unchanged."));
            }
        }
    }
    Ok(())
}

/// Create the customer and ISP VLAN interfaces on the saved physical trunk.
/// Existing WAN/LAN sections are only accepted when their protocol/type is compatible.
pub fn apply_core_vlans() -> Result<(), String> {
    let physical_parent = selected_parent()?;
    let parent = crate::utils::vendo_network::resolve_vlan_parent(&physical_parent)?;
    let parent_link = command_output("ip", &["link", "show", "dev", &parent])?;
    if !parent_link.status.success() {
        return Err(format!("Selected trunk interface {parent} is not currently present."));
    }

    for (index, vid) in VLAN_IDS.iter().enumerate() {
        let section = format!("librefi_vlan{vid}");
        let link_exists = command_output("ip", &["link", "show", "dev", VLAN_DEVICES[index]])
            .is_ok_and(|output| output.status.success());
        if link_exists && uci_get(&format!("network.{section}"))?.is_none() {
            return Err(format!("A Linux interface named {} already exists but is not managed by LibreFi; it was left untouched.", VLAN_DEVICES[index]));
        }
        verify_vlan_device(
            &section,
            VLAN_DEVICES[index],
            &parent,
            &vid.to_string(),
        )?;
    }

    ensure_section_type("lan", "interface")?;
    ensure_section_type("wan", "interface")?;
    ensure_section_type("wan2", "interface")?;
    if uci_get("network.lan")?.is_none() {
        return Err("OpenWrt network.lan interface is missing; no VLAN changes were made.".to_string());
    }
    if uci_get("network.lan.proto")?.as_deref() != Some("static") {
        return Err("OpenWrt network.lan must use a static address before assigning customer VLAN 30; it was left unchanged.".to_string());
    }
    if uci_get("network.wan")?.is_some()
        && uci_get("network.wan.proto")?.as_deref() != Some("dhcp")
    {
        return Err("Existing network.wan is not a DHCP client; it was left unchanged.".to_string());
    }
    if uci_get("network.wan2")?.is_some()
        && uci_get("network.wan2.proto")?.as_deref() != Some("dhcp")
    {
        return Err("Existing network.wan2 is not a DHCP client; it was left unchanged.".to_string());
    }
    if uci_get("firewall.wan")?.as_deref() != Some("zone") {
        return Err("OpenWrt firewall.wan zone is missing or has an unexpected type; no changes were made.".to_string());
    }

    let snapshot_dir = format!(
        "/tmp/librefi-core-vlans-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()
    );
    let backup = format!(r#"
        set -e
        mkdir -p '{snapshot_dir}'
        for name in network firewall; do
            [ ! -f "/etc/config/$name" ] || cp -p "/etc/config/$name" '{snapshot_dir}/'$name
        done
    "#);
    run_script(&backup).map_err(|error| format!("Could not back up OpenWrt network and firewall configuration; no changes were made. {error}"))?;

    let apply = format!(r#"
        set -e
        for vid in 10 20 30; do
            section="librefi_vlan$vid"
            device="vlan$vid"
            if ! uci -q get "network.$section" >/dev/null; then
                uci set "network.$section=device"
                uci set "network.$section.name=$device"
                uci set "network.$section.type=8021q"
                uci set "network.$section.ifname={parent}"
                uci set "network.$section.vid=$vid"
            fi
        done

        if ! uci -q get network.wan >/dev/null; then uci set network.wan=interface; fi
        uci set network.wan.proto=dhcp
        uci set network.wan.device=vlan10
        uci set network.wan.metric=10

        if ! uci -q get network.wan2 >/dev/null; then uci set network.wan2=interface; fi
        uci set network.wan2.proto=dhcp
        uci set network.wan2.device=vlan20
        uci set network.wan2.metric=20

        uci set network.lan.device=vlan30

        wan_networks="$(uci -q get firewall.wan.network 2>/dev/null || true)"
        case " $wan_networks " in
            *" wan2 "*) ;;
            *) uci add_list firewall.wan.network='wan2' ;;
        esac

        uci commit network
        uci commit firewall
        /etc/init.d/network reload
        /etc/init.d/firewall reload

        ubus call network.interface.lan status | grep -F '"up": true' >/dev/null
        ubus call network.interface.wan status >/dev/null
        ubus call network.interface.wan2 status >/dev/null
    "#);

    match run_script(&apply) {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&snapshot_dir);
            Ok(())
        }
        Err(apply_error) => {
            let rollback = format!(r#"
                set -e
                for name in network firewall; do
                    if [ -f '{snapshot_dir}/'$name ]; then
                        cp -p '{snapshot_dir}/'$name "/etc/config/$name"
                    fi
                done
                /etc/init.d/network reload
                /etc/init.d/firewall reload
            "#);
            let rollback_result = run_script(&rollback);
            let _ = std::fs::remove_dir_all(&snapshot_dir);
            match rollback_result {
                Ok(()) => Err(format!("VLAN 10/20/30 apply failed; previous network and firewall configuration was restored. {apply_error}")),
                Err(error) => Err(format!("VLAN 10/20/30 apply failed: {apply_error}. AUTOMATIC ROLLBACK FAILED: {error}")),
            }
        }
    }
}

pub fn network_status() -> serde_json::Value {
    let parent = crate::utils::vendo_network::load_config().parent_iface;
    let mut interfaces = serde_json::Map::new();
    for name in ["lan", "wan", "wan2"] {
        let status = command_output("ubus", &["call", &format!("network.interface.{name}"), "status"])
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok());
        interfaces.insert(name.to_string(), serde_json::json!({
            "configured": uci_get(&format!("network.{name}")).ok().flatten().is_some(),
            "up": status.as_ref().and_then(|value| value.get("up")).and_then(serde_json::Value::as_bool).unwrap_or(false),
            "device": status.as_ref().and_then(|value| value.get("l3_device").or_else(|| value.get("device"))).and_then(serde_json::Value::as_str)
        }));
    }
    serde_json::json!({
        "parent_iface": parent,
        "vlan_parent_iface": crate::utils::vendo_network::resolve_vlan_parent(&parent).ok(),
        "vlan_ids": VLAN_IDS,
        "interfaces": interfaces,
        "configured": uci_get("network.librefi_vlan10").ok().flatten().is_some()
            && uci_get("network.librefi_vlan20").ok().flatten().is_some()
            && uci_get("network.librefi_vlan30").ok().flatten().is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_vlan_ids_and_device_names_are_stable() {
        assert_eq!(VLAN_IDS, [10, 20, 30]);
        assert_eq!(VLAN_DEVICES, ["vlan10", "vlan20", "vlan30"]);
    }

    #[test]
    fn interface_names_reject_shell_metacharacters() {
        assert!(valid_iface_name("enp2s0"));
        assert!(!valid_iface_name("eth0;reboot"));
        assert!(!valid_iface_name("this-interface-name-is-too-long"));
    }
}
