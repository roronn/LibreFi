use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    process::Command,
};

const OID_IF_DESCR: &str = "1.3.6.1.2.1.2.2.1.2";
const OID_IF_TYPE: &str = "1.3.6.1.2.1.2.2.1.3";
const OID_IF_SPEED: &str = "1.3.6.1.2.1.2.2.1.5";
const OID_IF_OPER: &str = "1.3.6.1.2.1.2.2.1.8";
const OID_IF_HIGH_SPEED: &str = "1.3.6.1.2.1.31.1.1.1.15";
const OID_BRIDGE_PORT_IFINDEX: &str = "1.3.6.1.2.1.17.1.4.1.2";
const OID_FDB_PORT: &str = "1.3.6.1.2.1.17.4.3.1.2";
const OID_FDB_STATUS: &str = "1.3.6.1.2.1.17.4.3.1.3";
const OID_DOT1Q_PVID: &str = "1.3.6.1.2.1.17.7.1.4.5.1.1";
const OID_DOT1Q_EGRESS: &str = "1.3.6.1.2.1.17.7.1.4.3.1.2";
const OID_DOT1Q_UNTAGGED: &str = "1.3.6.1.2.1.17.7.1.4.3.1.4";

fn walk(host: &str, community: &str, oid: &str) -> Result<Vec<(String, String)>, String> {
    let output = Command::new("snmpwalk")
        .args(["-v2c", "-c", community, "-On", "-t", "2", "-r", "0", host, oid])
        .output()
        .map_err(|_| "SNMP client unavailable. Install the OpenWrt snmp-utils package and try again.".to_string())?;
    if !output.status.success() {
        return Err("SNMP query failed. Check the switch IP, read-only community, SNMP setting, and network access.".to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.lines().filter_map(|line| {
        let (oid, value) = line.split_once(" = ")?;
        Some((oid.trim().to_string(), value.trim().to_string()))
    }).collect())
}

fn suffix(oid: &str, base: &str) -> Option<String> {
    oid.strip_prefix(&format!("{base}.")).map(str::to_string)
}

fn integer(value: &str) -> Option<u64> {
    let raw = value.split_once(':').map(|(_, v)| v.trim()).unwrap_or(value.trim());
    if let Ok(number) = raw.parse::<u64>() {
        return Some(number);
    }
    let enum_value = raw.rsplit_once('(')?.1.strip_suffix(')')?;
    enum_value.parse().ok()
}

fn text_value(value: &str) -> String {
    value.split_once(':').map(|(_, v)| v.trim().trim_matches('"').to_string()).unwrap_or_else(|| value.to_string())
}

fn port_bitmap(value: &str) -> Vec<u32> {
    let Some((_, raw)) = value.split_once(':') else { return Vec::new() };
    raw.split_whitespace()
        .filter_map(|byte| u8::from_str_radix(byte, 16).ok())
        .enumerate()
        .flat_map(|(byte_index, byte)| {
            (0..8).filter_map(move |bit| {
                if byte & (1 << (7 - bit)) != 0 {
                    Some((byte_index * 8 + bit + 1) as u32)
                } else {
                    None
                }
            })
        })
        .collect()
}

fn mac_from_suffix(value: &str) -> Option<String> {
    let octets: Vec<u8> = value.split('.').map(str::parse).collect::<Result<_, _>>().ok()?;
    if octets.len() != 6 { return None; }
    Some(octets.iter().map(|v| format!("{v:02x}")).collect::<Vec<_>>().join(":"))
}

fn monitor_snmp_v2c(host: &str, community: &str) -> Result<Value, String> {
    host.parse::<IpAddr>().map_err(|_| "Enter a valid switch management IP address.".to_string())?;
    if community.is_empty() || community.len() > 128 || !community.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err("SNMP community must be 1–128 printable characters without spaces.".to_string());
    }

    let descr = walk(host, community, OID_IF_DESCR)?;
    let types = walk(host, community, OID_IF_TYPE)?;
    let speeds = walk(host, community, OID_IF_SPEED).unwrap_or_default();
    let high_speeds = walk(host, community, OID_IF_HIGH_SPEED).unwrap_or_default();
    let oper = walk(host, community, OID_IF_OPER)?;
    let bridge_map = walk(host, community, OID_BRIDGE_PORT_IFINDEX).unwrap_or_default();
    let fdb = walk(host, community, OID_FDB_PORT).unwrap_or_default();
    let fdb_status = walk(host, community, OID_FDB_STATUS).unwrap_or_default();
    let pvids = walk(host, community, OID_DOT1Q_PVID).unwrap_or_default();
    let vlan_egress = walk(host, community, OID_DOT1Q_EGRESS).unwrap_or_default();
    let vlan_untagged = walk(host, community, OID_DOT1Q_UNTAGGED).unwrap_or_default();

    let mut interfaces: BTreeMap<u32, HashMap<&str, String>> = BTreeMap::new();
    for (oid, value) in descr {
        if let Some(index) = suffix(&oid, OID_IF_DESCR).and_then(|v| v.parse::<u32>().ok()) {
            interfaces.entry(index).or_default().insert("name", text_value(&value));
        }
    }
    for (oid, value) in types {
        if let Some(index) = suffix(&oid, OID_IF_TYPE).and_then(|v| v.parse::<u32>().ok()) {
            interfaces.entry(index).or_default().insert("type", integer(&value).unwrap_or(0).to_string());
        }
    }
    for (oid, value) in speeds {
        if let Some(index) = suffix(&oid, OID_IF_SPEED).and_then(|v| v.parse::<u32>().ok()) {
            interfaces.entry(index).or_default().insert("speed", integer(&value).unwrap_or(0).to_string());
        }
    }
    for (oid, value) in high_speeds {
        if let Some(index) = suffix(&oid, OID_IF_HIGH_SPEED).and_then(|v| v.parse::<u32>().ok()) {
            interfaces.entry(index).or_default().insert("high_speed", integer(&value).unwrap_or(0).to_string());
        }
    }
    for (oid, value) in oper {
        if let Some(index) = suffix(&oid, OID_IF_OPER).and_then(|v| v.parse::<u32>().ok()) {
            interfaces.entry(index).or_default().insert("oper", integer(&value).unwrap_or(0).to_string());
        }
    }

    let mut bridge_to_if = HashMap::new();
    for (oid, value) in bridge_map {
        if let (Some(port), Some(ifindex)) = (suffix(&oid, OID_BRIDGE_PORT_IFINDEX).and_then(|v| v.parse::<u32>().ok()), integer(&value)) {
            bridge_to_if.insert(port, ifindex as u32);
        }
    }
    let learned_status: HashMap<String, u64> = fdb_status.into_iter().filter_map(|(oid, value)| {
        suffix(&oid, OID_FDB_STATUS).and_then(|key| integer(&value).map(|status| (key, status)))
    }).collect();
    let mut macs: HashMap<u32, Vec<String>> = HashMap::new();
    for (oid, value) in fdb {
        let Some(mac_suffix) = suffix(&oid, OID_FDB_PORT) else { continue };
        if learned_status.get(&mac_suffix) != Some(&3) { continue; }
        let (Some(mac), Some(bridge_port)) = (mac_from_suffix(&mac_suffix), integer(&value)) else { continue };
        if let Some(ifindex) = bridge_to_if.get(&(bridge_port as u32)) {
            macs.entry(*ifindex).or_default().push(mac);
        }
    }
    let mut pvid_by_if = HashMap::new();
    for (oid, value) in pvids {
        if let (Some(port), Some(pvid)) = (suffix(&oid, OID_DOT1Q_PVID).and_then(|v| v.parse::<u32>().ok()), integer(&value)) {
            if let Some(ifindex) = bridge_to_if.get(&port) { pvid_by_if.insert(*ifindex, pvid); }
        }
    }

    let untagged_by_vlan: HashMap<u32, Vec<u32>> = vlan_untagged.into_iter().filter_map(|(oid, value)| {
        suffix(&oid, OID_DOT1Q_UNTAGGED).and_then(|vlan| vlan.parse::<u32>().ok().map(|id| (id, port_bitmap(&value))))
    }).collect();
    let mut vlan_membership_by_if: HashMap<u32, Vec<String>> = HashMap::new();
    for (oid, value) in vlan_egress {
        let Some(vlan_id) = suffix(&oid, OID_DOT1Q_EGRESS).and_then(|v| v.parse::<u32>().ok()) else { continue };
        let untagged_ports = untagged_by_vlan.get(&vlan_id).cloned().unwrap_or_default();
        for bridge_port in port_bitmap(&value) {
            if let Some(ifindex) = bridge_to_if.get(&bridge_port) {
                let mode = if untagged_ports.contains(&bridge_port) { "untagged" } else { "tagged" };
                vlan_membership_by_if.entry(*ifindex).or_default().push(format!("VLAN {vlan_id} {mode}"));
            }
        }
    }

    let ports: Vec<Value> = interfaces.into_iter().filter_map(|(index, fields)| {
        if fields.get("type").and_then(|v| v.parse::<u32>().ok()) != Some(6) { return None; }
        let name = fields.get("name").cloned().unwrap_or_else(|| format!("ifIndex {index}"));
        let high = fields.get("high_speed").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        let raw = fields.get("speed").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        let speed_mbps = if high > 0 { high } else { raw / 1_000_000 };
        let learned = macs.get(&index).cloned().unwrap_or_default();
        let learned_mac = if learned.len() == 1 { json!(learned[0]) } else { Value::Null };
        Some(json!({
            "if_index": index,
            "port": name,
            "link": match fields.get("oper").map(String::as_str) { Some("1") => "up", Some("2") => "down", _ => "unknown" },
            "speed_mbps": if speed_mbps > 0 { json!(speed_mbps) } else { Value::Null },
            "pvid": pvid_by_if.get(&index).copied(),
            "learned_mac": learned_mac,
            "learned_mac_count": learned.len(),
            "vlan_membership": vlan_membership_by_if.get(&index).map(|items| items.join(", ")).unwrap_or_else(|| "Unavailable".to_string())
        }))
    }).collect();

    if ports.is_empty() {
        return Err("The switch returned no physical Ethernet interfaces through IF-MIB.".to_string());
    }
    Ok(json!({
        "ok": true,
        "switch_ip": host,
        "ports": ports,
        "notes": [
            "MAC addresses are learned forwarding-table entries; a port connected to an access point or downstream switch may learn multiple addresses.",
            "Tagged/untagged VLAN membership is shown only when the switch exposes Q-BRIDGE-MIB static VLAN tables."
        ]
    }))
}


/// Provider contract for read-only switch discovery.
///
/// Implementations return the same normalized JSON snapshot so the Admin API
/// and UI do not need to know which protocol or manufacturer supplied it.
pub trait SwitchProvider {
    fn provider_id(&self) -> &'static str;
    fn discover(&self) -> Result<Value, String>;
}

/// SNMP v2c adapter. Credentials are request-scoped and are never persisted.
pub struct SnmpV2cProvider<'a> {
    pub host: &'a str,
    pub community: &'a str,
}

impl SwitchProvider for SnmpV2cProvider<'_> {
    fn provider_id(&self) -> &'static str {
        "snmp-v2c"
    }

    fn discover(&self) -> Result<Value, String> {
        let mut snapshot = monitor_snmp_v2c(self.host, self.community)?;
        if let Some(object) = snapshot.as_object_mut() {
            object.insert("provider".to_string(), json!(self.provider_id()));
            object.insert("read_only".to_string(), json!(true));
            object.insert("capabilities".to_string(), json!({
                "port_inventory": "supported",
                "link_state": "supported",
                "speed": "supported_when_reported",
                "mac_to_port": "supported_when_forwarding_table_is_exposed",
                "vlan_membership": "supported_when_q_bridge_mib_is_exposed",
                "lldp_neighbors": "not_queried"
            }));
        }
        Ok(snapshot)
    }
}

/// Backward-compatible entry point used by the current Admin API.
pub fn monitor(host: &str, community: &str) -> Result<Value, String> {
    SnmpV2cProvider { host, community }.discover()
}
