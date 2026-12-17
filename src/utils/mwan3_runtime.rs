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

#[cfg(test)]
mod tests {
    use super::*;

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
