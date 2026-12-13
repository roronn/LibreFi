use serde::Serialize;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize)]
pub struct Mwan3RuntimeStatus {
    pub installed: bool,
    pub service_enabled: bool,
    pub running: bool,
    pub nft_table_present: bool,
    pub interfaces_status: String,
    pub message: String,
}

/// Inspect the OpenWrt mwan3-nft runtime without changing network state.
/// A present CLI alone is not treated as proof that routing is active.
pub fn runtime_status() -> Mwan3RuntimeStatus {
    let binary_present = Path::new("/usr/sbin/mwan3").is_file();
    let init_present = Path::new("/etc/init.d/mwan3").is_file();
    let installed = binary_present && init_present;

    let service_enabled = Path::new("/etc/rc.d/S20mwan3").exists()
        || Path::new("/etc/rc.d/S19mwan3").exists();

    // Check independently of the mwan3 binaries: a stale nftables table
    // must still be detected when the package or init script is missing.
    let nft_table_present = Command::new("nft")
        .args(["list", "table", "inet", "mwan3"])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);

    let (running, interfaces_status) = if installed && nft_table_present {
        match Command::new("/usr/sbin/mwan3").arg("interfaces").output() {
            Ok(output) if output.status.success() => (
                true,
                String::from_utf8_lossy(&output.stdout).trim().to_string(),
            ),
            Ok(output) => (
                false,
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ),
            Err(error) => (false, error.to_string()),
        }
    } else {
        (false, String::new())
    };

    let message = if !installed {
        "mwan3-nft is not installed. Multi-ISP settings are saved but routing is not active."
    } else if !service_enabled {
        "mwan3-nft is installed but its service is not enabled at startup."
    } else if !running {
        "mwan3-nft is installed, but its routing table or interface status is unavailable."
    } else {
        "mwan3-nft routing service is active. Check interface status for upstream health."
    }
    .to_string();

    Mwan3RuntimeStatus {
        installed,
        service_enabled,
        running,
        nft_table_present,
        interfaces_status,
        message,
    }
}


/// Apply the saved multi-WAN configuration with a file-level rollback.
///
/// This is intentionally explicit: saving settings never changes live routing.
/// The OpenWrt package and init script must already be installed.
pub fn apply_saved_config() -> Result<Mwan3RuntimeStatus, String> {
    use std::fs;
    use std::io::Write;
    use std::process::Command;

    // Disabling is an explicit apply operation too: stop live policy routing
    // and remove its boot-time enablement instead of trying to render an
    // enabled mwan3 configuration from a disabled saved setting.
    let config = crate::utils::multi_wan::load_multi_wan_config();
    if !config.enabled {
        let init_script = Path::new("/etc/init.d/mwan3");
        if init_script.is_file() {
            let stop = Command::new(init_script).arg("stop").output()
                .map_err(|error| format!("Unable to stop mwan3: {error}"))?;
            if !stop.status.success() {
                return Err(format!("Unable to stop mwan3: {}", String::from_utf8_lossy(&stop.stderr).trim()));
            }
            let disable = Command::new(init_script).arg("disable").output()
                .map_err(|error| format!("Unable to disable mwan3 at startup: {error}"))?;
            if !disable.status.success() {
                return Err(format!("Unable to disable mwan3 at startup: {}", String::from_utf8_lossy(&disable.stderr).trim()));
            }
        }

        let status = runtime_status();
        if status.nft_table_present || status.running {
            return Err("mwan3 was stopped, but its routing table or interface runtime is still present. Check the OpenWrt mwan3 service before relying on single-WAN routing.".to_string());
        }
        if status.service_enabled {
            return Err("mwan3 is stopped, but its startup service is still enabled.".to_string());
        }
        return Ok(status);
    }

    const CONFIG_PATH: &str = "/etc/config/mwan3";
    const TEMP_PATH: &str = "/etc/config/.mwan3.librefi.tmp";
    const BACKUP_PATH: &str = "/etc/config/.mwan3.librefi.backup";

    let config = crate::utils::multi_wan::load_multi_wan_config();
    let rendered = crate::utils::mwan3_config::render_mwan3_config(&config)?;

    if !Path::new("/etc/init.d/mwan3").is_file()
        || !Path::new("/usr/sbin/mwan3").is_file()
        || !Path::new("/usr/sbin/mwan3track").is_file()
    {
        return Err("mwan3-nft is not installed. Install and verify the OpenWrt package before applying ISP settings.".to_string());
    }

    let original = fs::read(CONFIG_PATH).ok();
    if let Some(bytes) = original.as_ref() {
        fs::write(BACKUP_PATH, bytes)
            .map_err(|error| format!("Unable to back up the current mwan3 configuration: {error}"))?;
    } else {
        let _ = fs::remove_file(BACKUP_PATH);
    }

    let write_result = (|| -> Result<(), String> {
        let mut file = fs::File::create(TEMP_PATH)
            .map_err(|error| format!("Unable to create temporary mwan3 configuration: {error}"))?;
        file.write_all(rendered.as_bytes())
            .map_err(|error| format!("Unable to write temporary mwan3 configuration: {error}"))?;
        file.sync_all()
            .map_err(|error| format!("Unable to sync temporary mwan3 configuration: {error}"))?;
        fs::rename(TEMP_PATH, CONFIG_PATH)
            .map_err(|error| format!("Unable to install mwan3 configuration: {error}"))?;
        Ok(())
    })();

    if let Err(error) = write_result {
        let _ = fs::remove_file(TEMP_PATH);
        return Err(error);
    }

    let apply_result = (|| -> Result<(), String> {
        let enable = Command::new("/etc/init.d/mwan3").arg("enable").output()
            .map_err(|error| format!("Unable to enable mwan3 at startup: {error}"))?;
        if !enable.status.success() {
            return Err(format!("Unable to enable mwan3 at startup: {}", String::from_utf8_lossy(&enable.stderr).trim()));
        }

        let reload = Command::new("/etc/init.d/mwan3").arg("reload").output()
            .map_err(|error| format!("Unable to reload mwan3: {error}"))?;
        if !reload.status.success() {
            return Err(format!("mwan3 rejected the new configuration: {}", String::from_utf8_lossy(&reload.stderr).trim()));
        }

        let nft = Command::new("nft").args(["list", "table", "inet", "mwan3"]).output()
            .map_err(|error| format!("Unable to verify mwan3 nftables table: {error}"))?;
        if !nft.status.success() {
            return Err("mwan3 reload returned success, but its nftables routing table is missing.".to_string());
        }

        let status = Command::new("/usr/sbin/mwan3").arg("interfaces").output()
            .map_err(|error| format!("Unable to read mwan3 interface status: {error}"))?;
        if !status.status.success() {
            return Err(format!("mwan3 interface status check failed: {}", String::from_utf8_lossy(&status.stderr).trim()));
        }
        Ok(())
    })();

    if let Err(apply_error) = apply_result {
        let rollback_result = match original {
            Some(bytes) => fs::write(CONFIG_PATH, bytes)
                .map_err(|error| format!("Unable to restore previous mwan3 configuration: {error}")),
            None => fs::remove_file(CONFIG_PATH)
                .or_else(|error| if error.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(error) })
                .map_err(|error| format!("Unable to remove failed mwan3 configuration: {error}")),
        };
        let reload_old = Command::new("/etc/init.d/mwan3").arg("reload").output();
        return match (rollback_result, reload_old) {
            (Ok(()), Ok(output)) if output.status.success() => {
                Err(format!("{apply_error} Previous mwan3 configuration was restored."))
            }
            (rollback, reload) => {
                let rollback_message = rollback.err().unwrap_or_else(|| "configuration file restored".to_string());
                let reload_message = reload
                    .map(|output| String::from_utf8_lossy(&output.stderr).trim().to_string())
                    .unwrap_or_else(|error| error.to_string());
                Err(format!("{apply_error} Rollback requires attention: {rollback_message}; reload: {reload_message}"))
            }
        };
    }

    Ok(runtime_status())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_status_is_safe_when_openwrt_tools_are_missing() {
        // The function must return a status object even on development systems.
        let status = runtime_status();
        if !Path::new("/usr/sbin/mwan3").is_file()
            || !Path::new("/etc/init.d/mwan3").is_file()
        {
            assert!(!status.installed);
            assert!(!status.running);
        }
    }
}
