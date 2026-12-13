use std::process::{Command, Output};

const VLAN_IDS: [u16; 3] = [10, 20, 30];

fn command_output(program: &str, args: &[&str]) -> Result<Output, String> {
    Command::new(program)
        .args(args)
        .output()
        .map_err(|error| format!("Unable to run {program}: {error}"))
}

fn valid_interface_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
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
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    })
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

#[cfg(test)]
mod tests {
    use super::VLAN_IDS;

    #[test]
    fn core_vlan_ids_are_stable() {
        assert_eq!(VLAN_IDS, [10, 20, 30]);
    }
}
