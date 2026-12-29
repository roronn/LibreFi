use crate::utils::multi_wan::{MultiWanConfig, validate_multi_wan_config};
use crate::utils::mwan3_config::render_mwan3_config;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;

const MWAN3_CONFIG: &str = "/etc/config/mwan3";

#[derive(Debug, Clone, serde::Serialize)]
pub struct Mwan3ApplyResult {
    pub applied: bool,
    pub backup_path: String,
    pub message: String,
}

fn command_succeeded(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| format!("Could not run {program}: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("{program} exited with status {}", output.status)
        } else {
            stderr
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn interface_in_wan_firewall_zone(firewall_config: &str, interface: &str) -> bool {
    let mut zones = HashMap::<String, (Option<String>, Vec<String>)>::new();
    for line in firewall_config.lines() {
        let Some(entry) = line.trim().strip_prefix("firewall.") else {
            continue;
        };
        let Some((section, setting)) = entry.split_once('.') else {
            continue;
        };
        let Some((field, _)) = setting.split_once('=') else {
            continue;
        };
        let Some((_, raw_value)) = line.trim().split_once('=') else {
            continue;
        };
        let value = raw_value
            .trim()
            .trim_matches(|character| character == '\'' || character == '"');
        let zone = zones.entry(section.to_string()).or_default();
        match field {
            "name" => zone.0 = Some(value.to_string()),
            "network" => zone.1.extend(value.split_whitespace().map(str::to_string)),
            _ => {}
        }
    }

    let in_wan_zone = zones.values().any(|(name, networks)| {
        name.as_deref() == Some("wan") && networks.iter().any(|network| network == interface)
    });
    let in_lan_zone = zones.values().any(|(name, networks)| {
        name.as_deref() == Some("lan") && networks.iter().any(|network| network == interface)
    });
    in_wan_zone && !in_lan_zone
}

fn verify_openwrt_interfaces(config: &MultiWanConfig) -> Result<(), String> {
    let firewall_config = command_succeeded("/sbin/uci", &["-q", "show", "firewall"])
        .map_err(|error| format!("Could not inspect OpenWrt firewall zones: {error}"))?;
    for isp in config.isps.iter().filter(|isp| isp.enabled) {
        let key = format!("network.{}", isp.interface);
        let output = Command::new("/sbin/uci")
            .args(["-q", "get", &key])
            .output()
            .map_err(|error| {
                format!(
                    "Could not inspect OpenWrt interface '{}': {error}",
                    isp.interface
                )
            })?;
        if !output.status.success() {
            return Err(format!(
                "OpenWrt logical interface '{}' does not exist. Configure it under Network → Interfaces before applying Multi-ISP.",
                isp.interface
            ));
        }
        if !interface_in_wan_firewall_zone(&firewall_config, &isp.interface) {
            return Err(format!(
                "OpenWrt logical interface '{}' must belong to the WAN firewall zone and must not also belong to the LAN zone before applying Multi-ISP.",
                isp.interface
            ));
        }
    }
    Ok(())
}

fn rollback(previous_config: Option<&[u8]>) -> Result<(), String> {
    match previous_config {
        Some(bytes) => fs::write(MWAN3_CONFIG, bytes).map_err(|error| {
            format!("Could not restore the previous mwan3 configuration: {error}")
        })?,
        None => {
            if Path::new(MWAN3_CONFIG).exists() {
                fs::remove_file(MWAN3_CONFIG).map_err(|error| {
                    format!("Could not remove the generated mwan3 configuration: {error}")
                })?;
            }
        }
    }
    command_succeeded("/etc/init.d/mwan3", &["restart"])
        .map(|_| ())
        .map_err(|error| {
            format!("Previous configuration was restored, but mwan3 restart failed: {error}")
        })
}

#[cfg(not(windows))]
pub fn install_mwan3_package() -> Result<String, String> {
    if Path::new("/usr/sbin/mwan3").is_file() && Path::new("/etc/init.d/mwan3").is_file() {
        return Ok("mwan3 is already installed.".to_string());
    }
    if !Path::new("/sbin/apk").is_file() && !Path::new("/usr/bin/apk").is_file() {
        return Err(
            "OpenWrt 25.12 apk package manager was not found. This installer supports OpenWrt 25.12 or newer."
                .to_string(),
        );
    }
    command_succeeded("apk", &["update"])
        .map_err(|error| format!("Could not refresh OpenWrt package indexes: {error}"))?;
    command_succeeded("apk", &["add", "mwan3"]).map_err(|error| {
        format!("Could not install the official OpenWrt mwan3 package: {error}")
    })?;
    if !Path::new("/usr/sbin/mwan3").is_file() || !Path::new("/etc/init.d/mwan3").is_file() {
        return Err(
            "The package manager completed, but the mwan3 executable or service file is missing."
                .to_string(),
        );
    }
    Ok("Official OpenWrt mwan3 package installed successfully.".to_string())
}

#[cfg(windows)]
pub fn install_mwan3_package() -> Result<String, String> {
    Err("mwan3 can only be installed when LibreFi is running on OpenWrt.".to_string())
}

/// Apply the saved ISP profile on OpenWrt. The existing mwan3 config is backed
/// up first and restored if the new config cannot be loaded.
#[cfg(not(windows))]
pub fn apply_multi_wan_config(config: &MultiWanConfig) -> Result<Mwan3ApplyResult, String> {
    validate_multi_wan_config(config)?;
    if !config.enabled {
        if Path::new("/etc/init.d/mwan3").is_file() {
            command_succeeded("/etc/init.d/mwan3", &["stop"])
                .map_err(|error| format!("Could not stop mwan3: {error}"))?;
            command_succeeded("/etc/init.d/mwan3", &["disable"])
                .map_err(|error| format!("Could not disable mwan3 at startup: {error}"))?;
        }
        return Ok(Mwan3ApplyResult {
            applied: true,
            backup_path: "Existing mwan3 configuration retained but inactive.".to_string(),
            message: "Multi-ISP routing disabled. mwan3 has been stopped and disabled at startup."
                .to_string(),
        });
    }

    let rendered = render_mwan3_config(config)?;
    if !Path::new("/usr/sbin/mwan3").is_file() || !Path::new("/etc/init.d/mwan3").is_file() {
        return Err(
            "The OpenWrt mwan3 package is not installed. Install the official OpenWrt 25.12 mwan3 package first, then retry."
                .to_string(),
        );
    }
    verify_openwrt_interfaces(config)?;

    let previous_config = if Path::new(MWAN3_CONFIG).exists() {
        Some(fs::read(MWAN3_CONFIG).map_err(|error| {
            format!("Could not back up the current mwan3 configuration: {error}")
        })?)
    } else {
        None
    };
    let backup_path = format!(
        "{MWAN3_CONFIG}.before-librefi-{}",
        crate::utils::db::current_timestamp()
    );
    if previous_config.is_some() {
        fs::copy(MWAN3_CONFIG, &backup_path)
            .map_err(|error| format!("Could not create mwan3 backup: {error}"))?;
    }

    let temporary_path = format!("{MWAN3_CONFIG}.librefi-new");
    fs::write(&temporary_path, rendered)
        .map_err(|error| format!("Could not write generated mwan3 configuration: {error}"))?;
    if let Err(error) = fs::rename(&temporary_path, MWAN3_CONFIG) {
        let _ = fs::remove_file(&temporary_path);
        return Err(format!(
            "Could not install generated mwan3 configuration: {error}"
        ));
    }

    let apply = command_succeeded("/etc/init.d/mwan3", &["enable"])
        .and_then(|_| command_succeeded("/etc/init.d/mwan3", &["restart"]));
    if let Err(error) = apply {
        let rollback_result = rollback(previous_config.as_deref());
        return Err(match rollback_result {
            Ok(()) => {
                format!("mwan3 apply failed and the previous configuration was restored: {error}")
            }
            Err(rollback_error) => {
                format!("mwan3 apply failed: {error}. Rollback also reported: {rollback_error}")
            }
        });
    }

    let status = command_succeeded("/usr/sbin/mwan3", &["status"]);
    let nft_table = command_succeeded("/usr/sbin/nft", &["list", "table", "inet", "mwan3"]);
    if status.is_err() || nft_table.is_err() {
        let detail = status.err().or_else(|| nft_table.err()).unwrap_or_default();
        let rollback_result = rollback(previous_config.as_deref());
        return Err(match rollback_result {
            Ok(()) => format!(
                "mwan3 did not report an active routing table; previous configuration restored. {detail}"
            ),
            Err(rollback_error) => format!(
                "mwan3 verification failed: {detail}. Rollback also reported: {rollback_error}"
            ),
        });
    }

    Ok(Mwan3ApplyResult {
        applied: true,
        backup_path: if previous_config.is_some() {
            backup_path
        } else {
            "No previous mwan3 configuration existed.".to_string()
        },
        message: "Multi-ISP configuration applied and mwan3 routing table verified.".to_string(),
    })
}

#[cfg(windows)]
pub fn apply_multi_wan_config(_config: &MultiWanConfig) -> Result<Mwan3ApplyResult, String> {
    Err("Applying mwan3 routing is available only when LibreFi is running on OpenWrt.".to_string())
}

#[cfg(test)]
mod wan_firewall_zone_tests {
    use super::interface_in_wan_firewall_zone;

    const FIREWALL: &str = r#"
firewall.@zone[0].name='lan'
firewall.@zone[0].network='lan lan30'
firewall.@zone[1].name='wan'
firewall.@zone[1].network='wan wan2 wan6'
"#;

    #[test]
    fn accepts_only_interfaces_assigned_to_wan_zone() {
        assert!(interface_in_wan_firewall_zone(FIREWALL, "wan"));
        assert!(interface_in_wan_firewall_zone(FIREWALL, "wan2"));
        assert!(!interface_in_wan_firewall_zone(FIREWALL, "lan"));
        assert!(!interface_in_wan_firewall_zone(FIREWALL, "lan30"));
        assert!(!interface_in_wan_firewall_zone(FIREWALL, "loopback"));
    }

    #[test]
    fn accepts_multiple_uci_list_entries_for_the_wan_zone() {
        let firewall = r#"
firewall.@zone[1].name='wan'
firewall.@zone[1].network='wan'
firewall.@zone[1].network='wan2'
"#;
        assert!(interface_in_wan_firewall_zone(firewall, "wan"));
        assert!(interface_in_wan_firewall_zone(firewall, "wan2"));
    }

    #[test]
    fn rejects_interfaces_assigned_to_both_lan_and_wan_zones() {
        let overlapping =
            format!("{FIREWALL}\nfirewall.@zone[2].name='lan'\nfirewall.@zone[2].network='wan2'\n");
        assert!(!interface_in_wan_firewall_zone(&overlapping, "wan2"));
    }
}
