use crate::utils::multi_wan::{MultiWanConfig, validate_multi_wan_config};
use std::fmt::Write;

/// Render a complete IPv4 mwan3 UCI configuration.
///
/// Primary members share metric 1 and retain their configured weights.
/// A backup-only ISP uses metric 2, so mwan3 selects it only after all
/// healthy metric-1 members are unavailable. Recovery is delayed using
/// mwan3track's supported `up` threshold and `recovery_interval`.
pub fn render_mwan3_config(config: &MultiWanConfig) -> Result<String, String> {
    validate_multi_wan_config(config)?;
    if !config.enabled {
        return Err(
            "Multi-ISP routing is disabled; refusing to generate an active mwan3 configuration."
                .to_string(),
        );
    }

    let enabled: Vec<_> = config.isps.iter().filter(|isp| isp.enabled).collect();
    if enabled.iter().filter(|isp| isp.backup_only).count() > 1 {
        return Err("Only one backup-only ISP is supported.".to_string());
    }

    let recovery_interval = 10u32;
    let recovery_checks = config
        .failback_delay_seconds
        .div_ceil(recovery_interval)
        .max(1);

    let mut output = String::from("config globals 'globals'\n\toption mmx_mask '0x3F00'\n\n");
    let mut members = Vec::new();

    for (index, isp) in enabled.iter().enumerate() {
        // mwan3 interface section names must match OpenWrt logical
        // network interface names referenced by member sections.
        writeln!(output, "config interface '{}'", isp.interface).unwrap();
        output.push_str("\toption enabled '1'\n\toption family 'ipv4'\n");
        output.push_str("\toption reliability '1'\n\toption count '1'\n");
        output.push_str("\toption timeout '4'\n\toption interval '10'\n");
        output.push_str("\toption down '5'\n");
        writeln!(output, "\toption up '{}'", recovery_checks).unwrap();
        output.push_str("\toption failure_interval '10'\n");
        writeln!(output, "\toption recovery_interval '{}'", recovery_interval).unwrap();
        output.push_str("\tlist track_ip '1.1.1.1'\n");
        output.push_str("\tlist track_ip '9.9.9.9'\n\n");

        if isp.backup_only {
            let member = format!("b{}", index + 1);
            writeln!(output, "config member '{}'", member).unwrap();
            writeln!(output, "\toption interface '{}'", isp.interface).unwrap();
            output.push_str("\toption metric '2'\n\toption weight '1'\n\n");
            members.push(member);
        } else if isp.weight > 0 {
            let member = format!("p{}", index + 1);
            writeln!(output, "config member '{}'", member).unwrap();
            writeln!(output, "\toption interface '{}'", isp.interface).unwrap();
            output.push_str("\toption metric '1'\n");
            writeln!(output, "\toption weight '{}'", isp.weight).unwrap();
            output.push('\n');
            members.push(member);
        }
    }

    output.push_str("config policy 'balanced'\n");
    for member in &members {
        writeln!(output, "\tlist use_member '{}'", member).unwrap();
    }
    output.push_str("\toption last_resort 'unreachable'\n\n");
    // Keep LibreFi's captive portal, management LAN, AP and vendo subnets
    // on their directly connected routes instead of sending them through mwan3.
    for (name, subnet) in [
        ("local_10", "10.0.0.0/8"),
        ("local_172", "172.16.0.0/12"),
        ("local_192", "192.168.0.0/16"),
        ("loopback", "127.0.0.0/8"),
        ("link_local", "169.254.0.0/16"),
    ] {
        writeln!(output, "config rule '{}'", name).unwrap();
        writeln!(output, "\toption dest_ip '{}'", subnet).unwrap();
        output.push_str("\toption use_policy 'default'\n\toption family 'ipv4'\n\n");
    }

    output.push_str("config rule 'default_rule_v4'\n");
    output.push_str("\toption enabled '1'\n");
    output.push_str("\toption dest_ip '0.0.0.0/0'\n");
    output.push_str("\toption use_policy 'balanced'\n");
    output.push_str("\toption family 'ipv4'\n");

    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::multi_wan::{IspConfig, MultiWanConfig};

    fn isp(id: &str, interface: &str, weight: u8, backup_only: bool) -> IspConfig {
        IspConfig {
            id: id.to_string(),
            name: id.to_string(),
            interface: interface.to_string(),
            enabled: true,
            weight,
            backup_only,
        }
    }

    #[test]
    fn renders_weighted_primary_members_at_same_metric() {
        let config = MultiWanConfig {
            enabled: true,
            isps: vec![
                isp("first", "wan", 70, false),
                isp("second", "wan2", 30, false),
            ],
            ..MultiWanConfig::default()
        };
        let rendered = render_mwan3_config(&config).unwrap();
        assert!(rendered.contains("config member 'p1'"));
        assert!(rendered.contains("config interface 'wan'"));
        assert!(rendered.contains("config interface 'wan2'"));
        assert!(rendered.contains("config member 'p2'"));
        assert!(rendered.contains("option metric '1'\n\toption weight '70'"));
        assert!(rendered.contains("option metric '1'\n\toption weight '30'"));
        assert!(rendered.contains("list use_member 'p1'"));
        assert!(rendered.contains("list use_member 'p2'"));
    }

    #[test]
    fn renders_backup_only_member_at_higher_metric() {
        let config = MultiWanConfig {
            enabled: true,
            isps: vec![
                isp("primary", "wan", 100, false),
                isp("backup", "wan2", 0, true),
            ],
            ..MultiWanConfig::default()
        };
        let rendered = render_mwan3_config(&config).unwrap();
        assert!(!rendered.contains("config member 'p2'"));
        assert!(rendered.contains("config interface 'wan2'"));
        assert!(rendered.contains("config member 'b2'"));
        assert!(rendered.contains("option metric '2'\n\toption weight '1'"));
        assert!(rendered.contains("list use_member 'b2'"));
    }

    #[test]
    fn uses_supported_recovery_threshold_for_failback_delay() {
        let config = MultiWanConfig {
            enabled: true,
            isps: vec![isp("first", "wan", 100, false)],
            failback_delay_seconds: 300,
        };
        let rendered = render_mwan3_config(&config).unwrap();
        assert!(rendered.contains("option recovery_interval '10'"));
        assert!(rendered.contains("option up '30'"));
    }

    #[test]
    fn skips_disabled_isp_and_allows_a_zero_weight_backup() {
        let mut disabled = isp("offline", "wan2", 40, false);
        disabled.enabled = false;
        let config = MultiWanConfig {
            enabled: true,
            isps: vec![isp("first", "wan", 100, false), disabled],
            ..MultiWanConfig::default()
        };
        let rendered = render_mwan3_config(&config).unwrap();
        assert!(!rendered.contains("wan2"));

        let config = MultiWanConfig {
            enabled: true,
            isps: vec![
                isp("first", "wan", 100, false),
                isp("backup1", "wan2", 0, true),
            ],
            ..MultiWanConfig::default()
        };
        assert!(render_mwan3_config(&config).is_ok());
    }

    #[test]
    fn refuses_to_render_when_disabled() {
        assert!(render_mwan3_config(&MultiWanConfig::default()).is_err());
    }
}
