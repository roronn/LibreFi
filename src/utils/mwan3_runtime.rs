use serde::Serialize;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize)]
pub struct Mwan3RuntimeStatus {
    pub installed: bool,
    pub service_enabled: bool,
    pub running: bool,
    pub routing_rules_present: bool,
    pub interfaces_status: String,
    pub message: String,
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn has_mwan3_nft_table(rules: &str) -> bool {
    rules.lines().any(|line| {
        let line = line.trim();
        line == "table inet mwan3" || line.starts_with("table inet mwan3 ")
    })
}

fn has_mwan3_iptables_rules(rules: &str) -> bool {
    rules.lines().any(|line| line.contains("mwan3_"))
}

fn routing_rules_present() -> bool {
    // OpenWrt 25.12 uses the nftables-native mwan3 implementation, which
    // owns table inet mwan3. Retain detection for older iptables-based builds.
    if command_output("/usr/sbin/nft", &["list", "table", "inet", "mwan3"])
        .is_some_and(|rules| has_mwan3_nft_table(&rules))
    {
        return true;
    }

    command_output("/usr/sbin/iptables", &["-t", "mangle", "-S"])
        .is_some_and(|rules| has_mwan3_iptables_rules(&rules))
}

/// Inspect the installed mwan3 runtime without changing network state.
/// OpenWrt 25.12 uses the nftables-native mwan3 package and does not require
/// the legacy iptables executable for runtime detection.
pub fn runtime_status() -> Mwan3RuntimeStatus {
    let binary_present = Path::new("/usr/sbin/mwan3").is_file();
    let init_present = Path::new("/etc/init.d/mwan3").is_file();
    let installed = binary_present && init_present;

    let service_enabled =
        Path::new("/etc/rc.d/S20mwan3").exists() || Path::new("/etc/rc.d/S19mwan3").exists();

    let rules_present = routing_rules_present();
    let interfaces_status = if installed {
        command_output("/usr/sbin/mwan3", &["interfaces"])
            .unwrap_or_else(|| "Unable to read mwan3 interface status.".to_string())
            .trim()
            .to_string()
    } else {
        String::new()
    };
    let running = installed && rules_present;

    let message = if !installed {
        "mwan3 is not installed. Multi-ISP settings are saved but routing is not active."
    } else if !service_enabled {
        "mwan3 is installed but its service is not enabled at startup."
    } else if !running {
        "mwan3 is installed, but its routing rules are not active."
    } else {
        "mwan3 routing rules are active. Check interface status for upstream health."
    }
    .to_string();

    Mwan3RuntimeStatus {
        installed,
        service_enabled,
        running,
        routing_rules_present: rules_present,
        interfaces_status,
        message,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenWrtNetworkInterface {
    pub name: String,
    pub proto: Option<String>,
    pub device: Option<String>,
    pub l3_device: Option<String>,
    pub up: bool,
    pub available: bool,
    pub status: String,
}

#[cfg(any(not(windows), test))]
fn parse_uci_interface_names(output: &str) -> Vec<String> {
    let mut names = output
        .lines()
        .filter_map(|line| {
            let (section, kind) = line.trim().split_once('=')?;
            if kind.trim() != "interface" {
                return None;
            }
            let name = section.strip_prefix("network.")?;
            let valid = !name.is_empty()
                && name.len() <= 15
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte));
            valid.then(|| name.to_string())
        })
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();
    names
}

#[cfg(not(windows))]
pub fn detect_openwrt_network_interfaces() -> Result<Vec<OpenWrtNetworkInterface>, String> {
    let output = Command::new("/sbin/uci")
        .args(["-q", "show", "network"])
        .output()
        .map_err(|error| format!("Could not read OpenWrt network configuration: {error}"))?;
    if !output.status.success() {
        return Err("OpenWrt network configuration could not be read with UCI.".to_string());
    }

    let names = parse_uci_interface_names(&String::from_utf8_lossy(&output.stdout));
    let mut interfaces = Vec::with_capacity(names.len());

    for name in names {
        let object = format!("network.interface.{name}");
        let status_output = Command::new("/sbin/ubus")
            .args(["call", &object, "status"])
            .output();

        let parsed = status_output
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok());

        let up = parsed
            .as_ref()
            .and_then(|value| value.get("up"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let available = parsed
            .as_ref()
            .and_then(|value| value.get("available"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let proto = parsed
            .as_ref()
            .and_then(|value| value.get("proto"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let device = parsed
            .as_ref()
            .and_then(|value| value.get("device"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let l3_device = parsed
            .as_ref()
            .and_then(|value| value.get("l3_device"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);

        let state = if parsed.is_none() {
            "Unknown"
        } else if up {
            "Up"
        } else if available {
            "Down"
        } else {
            "Unavailable"
        };

        interfaces.push(OpenWrtNetworkInterface {
            name,
            proto,
            device,
            l3_device,
            up,
            available,
            status: state.to_string(),
        });
    }

    Ok(interfaces)
}

#[cfg(windows)]
pub fn detect_openwrt_network_interfaces() -> Result<Vec<OpenWrtNetworkInterface>, String> {
    Err(
        "OpenWrt interface detection is available only when LibreFi is running on OpenWrt."
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_named_uci_logical_interfaces() {
        let output = "network.loopback=interface\nnetwork.loopback.device='lo'\nnetwork.wan=interface\nnetwork.wan.device='eth0.10'\nnetwork.br_lan=device\nnetwork.bad;name=interface\nnetwork.wan2=interface\n";
        assert_eq!(
            parse_uci_interface_names(output),
            vec![
                "loopback".to_string(),
                "wan".to_string(),
                "wan2".to_string(),
            ]
        );
    }

    #[test]
    fn detects_openwrt_25_12_nftables_table() {
        assert!(has_mwan3_nft_table(
            "table inet mwan3 {\n\tchain prerouting {\n}"
        ));
        assert!(!has_mwan3_nft_table("table inet fw4 {\n}"));
    }

    #[test]
    fn detects_legacy_mwan3_mangle_rules() {
        assert!(has_mwan3_iptables_rules(
            "-N mwan3_hook\n-A PREROUTING -j mwan3_hook"
        ));
        assert!(!has_mwan3_iptables_rules("-N INPUT\n-A INPUT -j ACCEPT"));
    }

    #[test]
    fn runtime_status_is_safe_when_openwrt_tools_are_missing() {
        // The function must return a status object even on development systems.
        let status = runtime_status();
        if !Path::new("/usr/sbin/mwan3").is_file() || !Path::new("/etc/init.d/mwan3").is_file() {
            assert!(!status.installed);
            assert!(!status.running);
        }
    }
}
