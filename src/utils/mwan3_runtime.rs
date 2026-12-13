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

fn has_mwan3_rules(rules: &str) -> bool {
    rules.lines().any(|line| line.contains("mwan3_"))
}

/// Inspect the OpenWrt 25.12 mwan3 runtime without changing network state.
/// A present CLI alone is not treated as proof that routing is active.
pub fn runtime_status() -> Mwan3RuntimeStatus {
    let binary_present = Path::new("/usr/sbin/mwan3").is_file();
    let init_present = Path::new("/etc/init.d/mwan3").is_file();
    let iptables_present = Path::new("/usr/sbin/iptables").is_file();
    let installed = binary_present && init_present && iptables_present;

    let service_enabled = Path::new("/etc/rc.d/S20mwan3").exists()
        || Path::new("/etc/rc.d/S19mwan3").exists();

    // OpenWrt 25.12's official mwan3 package uses iptables/ipset. On fw4
    // systems the iptables frontend is nft-backed; it does not create a
    // standalone table named "inet mwan3". Detect its actual mangle rules.
    let routing_rules_present = Command::new("/usr/sbin/iptables")
        .args(["-t", "mangle", "-S"])
        .output()
        .map(|output| {
            output.status.success()
                && has_mwan3_rules(&String::from_utf8_lossy(&output.stdout))
        })
        .unwrap_or(false);

    let interfaces_status = if installed {
        match Command::new("/usr/sbin/mwan3").arg("interfaces").output() {
            Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout).trim().to_string(),
            Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_string(),
            Err(error) => error.to_string(),
        }
    } else {
        String::new()
    };
    let running = installed && routing_rules_present;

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
        routing_rules_present,
        interfaces_status,
        message,
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_official_mwan3_mangle_rules() {
        assert!(has_mwan3_rules("-N mwan3_hook\n-A PREROUTING -j mwan3_hook"));
        assert!(!has_mwan3_rules("-N INPUT\n-A INPUT -j ACCEPT"));
    }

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
