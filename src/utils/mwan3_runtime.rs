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

    let nft_table_present = if installed {
        Command::new("nft")
            .args(["list", "table", "inet", "mwan3"])
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    } else {
        false
    };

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
