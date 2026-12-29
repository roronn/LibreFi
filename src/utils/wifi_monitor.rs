use crate::utils::db::{self, Session};
use crate::utils::network_config;
use redb::ReadableDatabase;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::net::Ipv4Addr;
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::thread;
use std::time::Duration;

pub const DEFAULT_INTERVAL_SECONDS: u64 = 15;
pub const DEFAULT_INACTIVITY_TIMEOUT_SECONDS: u64 = 120;

const MIN_INTERVAL_SECONDS: u64 = 5;
const MAX_INTERVAL_SECONDS: u64 = 60;
const MIN_INACTIVITY_TIMEOUT_SECONDS: u64 = 60;
const MAX_INACTIVITY_TIMEOUT_SECONDS: u64 = 900;

static ACTIVE_CUSTOMER_DEVICES: LazyLock<Mutex<HashMap<String, HashSet<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static DEVICE_DISCONNECTED_AT: LazyLock<Mutex<HashMap<String, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static CUSTOMER_REQUEST_ACTIVITY: LazyLock<Mutex<HashMap<String, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static CUSTOMER_DEVICE_REQUEST_ACTIVITY: LazyLock<Mutex<HashMap<String, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WifiDetectionSettings {
    pub interval_seconds: u64,
    pub inactivity_timeout_seconds: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TrackedClient {
    session_id: String,
    logical_device_id: Option<String>,
    ip: String,
    mac: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TrafficBytes {
    upload: u64,
    download: u64,
}

pub fn configured_settings() -> WifiDetectionSettings {
    let read_setting = |key: &str, default: u64, min: u64, max: u64| {
        let Ok(txn) = db::get_db().begin_read() else {
            return default;
        };
        let Ok(table) = txn.open_table(db::CONFIG_TABLE) else {
            return default;
        };
        table
            .get(key)
            .ok()
            .flatten()
            .and_then(|value| value.value().parse::<u64>().ok())
            .filter(|value| (min..=max).contains(value))
            .unwrap_or(default)
    };

    let interval_seconds = read_setting(
        "wifi_detection_interval_seconds",
        DEFAULT_INTERVAL_SECONDS,
        MIN_INTERVAL_SECONDS,
        MAX_INTERVAL_SECONDS,
    );
    let mut inactivity_timeout_seconds = read_setting(
        "wifi_detection_timeout_seconds",
        DEFAULT_INACTIVITY_TIMEOUT_SECONDS,
        MIN_INACTIVITY_TIMEOUT_SECONDS,
        MAX_INACTIVITY_TIMEOUT_SECONDS,
    );
    if inactivity_timeout_seconds < interval_seconds.saturating_mul(2) {
        inactivity_timeout_seconds = DEFAULT_INACTIVITY_TIMEOUT_SECONDS.max(interval_seconds * 2);
    }

    WifiDetectionSettings {
        interval_seconds,
        inactivity_timeout_seconds: inactivity_timeout_seconds.min(MAX_INACTIVITY_TIMEOUT_SECONDS),
    }
}

pub fn validate_settings(interval_seconds: u64, timeout_seconds: u64) -> Result<(), String> {
    if !(MIN_INTERVAL_SECONDS..=MAX_INTERVAL_SECONDS).contains(&interval_seconds) {
        return Err("Traffic check interval must be between 5 and 60 seconds".to_string());
    }
    if !(MIN_INACTIVITY_TIMEOUT_SECONDS..=MAX_INACTIVITY_TIMEOUT_SECONDS).contains(&timeout_seconds)
    {
        return Err("No-traffic detection delay must be between 60 and 900 seconds".to_string());
    }
    if timeout_seconds < interval_seconds.saturating_mul(2) {
        return Err(
            "No-traffic detection delay must be at least twice the traffic check interval"
                .to_string(),
        );
    }
    Ok(())
}

/// Records a real authenticated customer HTTP request for aggregate
/// session connectivity. It is intentionally not attributed to every device.
pub fn record_customer_activity(session_id: &str) {
    if let Ok(mut activity) = CUSTOMER_REQUEST_ACTIVITY.lock() {
        activity.insert(session_id.to_string(), db::current_timestamp());
    }
}

/// Marks only the cryptographically or token-authenticated logical device as
/// active. This does not mark the other phones sharing the voucher as active.
pub fn record_device_activity(session_id: &str, logical_device_id: &str) {
    let now = db::current_timestamp();
    if let Ok(mut activity) = CUSTOMER_DEVICE_REQUEST_ACTIVITY.lock() {
        activity.insert(format!("{session_id}:{logical_device_id}"), now);
    }
    if let Ok(mut active) = ACTIVE_CUSTOMER_DEVICES.lock() {
        active
            .entry(session_id.to_string())
            .or_default()
            .insert(logical_device_id.to_string());
    }
    if let Ok(mut disconnected) = DEVICE_DISCONNECTED_AT.lock() {
        disconnected.remove(&format!("{session_id}:{logical_device_id}"));
    }
}

fn take_customer_request_activity() -> HashMap<String, u64> {
    CUSTOMER_REQUEST_ACTIVITY
        .lock()
        .map(|mut activity| std::mem::take(&mut *activity))
        .unwrap_or_default()
}

/// Returns whether a different registered device for this session has recent
/// gateway traffic. All browser keys belonging to the current logical device
/// are excluded together.
fn device_is_active_in(
    active: &HashMap<String, HashSet<String>>,
    session_id: &str,
    logical_device_id: &str,
) -> bool {
    active
        .get(session_id)
        .is_some_and(|keys| keys.contains(logical_device_id))
}

fn has_other_active_device_in(
    active: &HashMap<String, HashSet<String>>,
    session_id: &str,
    current_logical_device_id: Option<&str>,
) -> bool {
    active.get(session_id).is_some_and(|keys| {
        keys.iter()
            .any(|key| Some(key.as_str()) != current_logical_device_id)
    })
}

pub fn is_device_active(session_id: &str, logical_device_id: &str) -> bool {
    ACTIVE_CUSTOMER_DEVICES
        .lock()
        .map(|active| device_is_active_in(&active, session_id, logical_device_id))
        .unwrap_or(true)
}

/// Returns the time this registered device was first observed inactive by the
/// gateway traffic monitor. A missing value means disconnection is not yet
/// established, so recovery must remain pending.
#[cfg(test)]
pub(crate) fn set_device_recovery_state_for_test(
    session_id: &str,
    logical_device_id: &str,
    active: bool,
    disconnected_at: Option<u64>,
) {
    let key = format!("{session_id}:{logical_device_id}");
    if let Ok(mut devices) = ACTIVE_CUSTOMER_DEVICES.lock() {
        let entry = devices.entry(session_id.to_string()).or_default();
        if active {
            entry.insert(logical_device_id.to_string());
        } else {
            entry.remove(logical_device_id);
        }
    }
    if let Ok(mut disconnected) = DEVICE_DISCONNECTED_AT.lock() {
        match disconnected_at {
            Some(timestamp) => {
                disconnected.insert(key, timestamp);
            }
            None => {
                disconnected.remove(&key);
            }
        }
    }
}

pub fn device_disconnected_at(session_id: &str, logical_device_id: &str) -> Option<u64> {
    let key = format!("{session_id}:{logical_device_id}");
    DEVICE_DISCONNECTED_AT
        .lock()
        .ok()
        .and_then(|disconnected| disconnected.get(&key).copied())
}

pub fn has_other_active_device(session_id: &str, current_logical_device_id: Option<&str>) -> bool {
    ACTIVE_CUSTOMER_DEVICES
        .lock()
        .map(|active| has_other_active_device_in(&active, session_id, current_logical_device_id))
        .unwrap_or(true)
}

fn publish_active_devices(
    clients: &HashMap<String, TrackedClient>,
    last_activity_at: &HashMap<String, u64>,
    now: u64,
    timeout_seconds: u64,
) -> HashSet<String> {
    let previous_disconnected = DEVICE_DISCONNECTED_AT
        .lock()
        .map(|disconnected| disconnected.clone())
        .unwrap_or_default();
    let mut authenticated_activity = CUSTOMER_DEVICE_REQUEST_ACTIVITY
        .lock()
        .map(|activity| activity.clone())
        .unwrap_or_default();
    authenticated_activity
        .retain(|_, timestamp| !inactivity_timeout_elapsed(*timestamp, now, timeout_seconds));
    if let Ok(mut activity) = CUSTOMER_DEVICE_REQUEST_ACTIVITY.lock() {
        *activity = authenticated_activity.clone();
    }
    let mut active_by_session = HashMap::<String, HashSet<String>>::new();
    let mut disconnected_by_device = HashMap::<String, u64>::new();

    for (counter_key, client) in clients {
        let Some(logical_device_id) = client.logical_device_id.as_ref() else {
            continue;
        };
        let request_key = format!("{}:{}", client.session_id, logical_device_id);
        let last = last_activity_at
            .get(counter_key)
            .copied()
            .unwrap_or(now)
            .max(
                authenticated_activity
                    .get(&request_key)
                    .copied()
                    .unwrap_or(0),
            );
        if !inactivity_timeout_elapsed(last, now, timeout_seconds) {
            active_by_session
                .entry(client.session_id.clone())
                .or_default()
                .insert(logical_device_id.clone());
        } else {
            let key = format!("{}:{}", client.session_id, logical_device_id);
            let disconnected_at = previous_disconnected.get(&key).copied().unwrap_or(now);
            disconnected_by_device.insert(key, disconnected_at);
        }
    }

    // A logical device may have several browser keys/IPs. If any one of
    // those browser paths is still active, clear its disconnect marker so a
    // later idle transition starts a fresh grace period.
    for (session_id, active_ids) in &active_by_session {
        for logical_device_id in active_ids {
            disconnected_by_device.remove(&format!("{session_id}:{logical_device_id}"));
        }
    }

    let mut changed_sessions = HashSet::new();
    if let Ok(mut active) = ACTIVE_CUSTOMER_DEVICES.lock() {
        let all_sessions: HashSet<String> = active
            .keys()
            .chain(active_by_session.keys())
            .cloned()
            .collect();
        for session_id in all_sessions {
            let before = active.get(&session_id).cloned().unwrap_or_default();
            let after = active_by_session
                .get(&session_id)
                .cloned()
                .unwrap_or_default();
            if before != after {
                changed_sessions.insert(session_id);
            }
        }
        *active = active_by_session;
    }
    if let Ok(mut disconnected) = DEVICE_DISCONNECTED_AT.lock() {
        *disconnected = disconnected_by_device;
    }
    changed_sessions
}

fn session_key(session_id: &str) -> String {
    let digest = Sha256::digest(session_id.as_bytes());
    let mut key = String::with_capacity(64);
    for byte in digest.iter() {
        key.push_str(&format!("{byte:02x}"));
    }
    key
}

fn desired_clients(
    sessions: &[(String, Session)],
    device_clients: &[(String, String, String, String, Option<String>)],
) -> HashMap<String, TrackedClient> {
    let sessions_by_id: HashMap<&str, &Session> = sessions
        .iter()
        .map(|(id, session)| (id.as_str(), session))
        .collect();
    let mut clients = HashMap::new();
    let mut sessions_with_device_ip = HashSet::new();
    let mut ip_owners = HashMap::<String, HashSet<String>>::new();

    for (key_hash, logical_device_id, session_id, raw_ip, raw_mac) in device_clients {
        let Some(session) = sessions_by_id.get(session_id.as_str()) else {
            continue;
        };
        if session.paused || session.remaining_seconds == 0 || session.expired_at.is_some() {
            continue;
        }
        let Ok(ip) = raw_ip.parse::<Ipv4Addr>() else {
            continue;
        };
        let ip = ip.to_string();
        sessions_with_device_ip.insert(session_id.clone());
        ip_owners
            .entry(ip.clone())
            .or_default()
            .insert(session_id.clone());
        clients.insert(
            session_key(&format!("{session_id}:{key_hash}")),
            TrackedClient {
                session_id: session_id.clone(),
                logical_device_id: Some(logical_device_id.clone()),
                ip,
                mac: raw_mac.clone(),
            },
        );
    }

    for (session_id, session) in sessions {
        if session.paused
            || session.remaining_seconds == 0
            || session.expired_at.is_some()
            || sessions_with_device_ip.contains(session_id)
        {
            continue;
        }
        let Ok(ip) = session.ip.parse::<Ipv4Addr>() else {
            continue;
        };
        let ip = ip.to_string();
        ip_owners
            .entry(ip.clone())
            .or_default()
            .insert(session_id.clone());
        clients.insert(
            session_key(session_id),
            TrackedClient {
                session_id: session_id.clone(),
                logical_device_id: None,
                ip,
                mac: None,
            },
        );
    }

    clients.retain(|_, client| {
        ip_owners
            .get(&client.ip)
            .is_some_and(|owners| owners.len() == 1)
    });
    clients
}

fn run_nft_script(script: &str) -> Result<(), String> {
    let mut child = Command::new("nft")
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Unable to start nftables traffic monitor: {error}"))?;
    child
        .stdin
        .take()
        .ok_or_else(|| "Unable to open nftables script input".to_string())?
        .write_all(script.as_bytes())
        .map_err(|error| error.to_string())?;
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "Unable to configure nftables traffic monitor: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

fn rebuild_nft_rules(
    lan_interface: &str,
    clients: &HashMap<String, TrackedClient>,
) -> Result<(), String> {
    // This table is dedicated to LibreFi's monitor and does not modify the
    // captive-portal or allowed-MAC tables/chains.
    let _ = Command::new("nft")
        .args(["delete", "table", "inet", "librefi_monitor"])
        .output();

    let mut script = String::from(
        "table inet librefi_monitor {\n  chain customer_traffic {\n    type filter hook forward priority 10; policy accept;\n",
    );
    for (key, client) in clients {
        let ip = client
            .ip
            .parse::<Ipv4Addr>()
            .map_err(|_| "Invalid customer IPv4 address in traffic monitor".to_string())?;
        script.push_str(&format!(
            "    iifname \"{}\" ip saddr {} counter comment \"up_{}\"\n",
            lan_interface, ip, key
        ));
        script.push_str(&format!(
            "    oifname \"{}\" ip daddr {} counter comment \"down_{}\"\n",
            lan_interface, ip, key
        ));
    }
    script.push_str("  }\n}\n");
    run_nft_script(&script)
}

fn read_counter_snapshot() -> Result<HashMap<String, TrafficBytes>, String> {
    let output = Command::new("nft")
        .args([
            "-j",
            "list",
            "chain",
            "inet",
            "librefi_monitor",
            "customer_traffic",
        ])
        .output()
        .map_err(|error| format!("Unable to read nftables traffic counters: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "Unable to read nftables traffic counters: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let value: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("Invalid nftables counter response: {error}"))?;
    let mut counters = HashMap::<String, TrafficBytes>::new();

    for item in value
        .get("nftables")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(rule) = item.get("rule") else {
            continue;
        };
        let Some(comment) = rule.get("comment").and_then(Value::as_str) else {
            continue;
        };
        let Some(counter) = rule
            .get("expr")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find_map(|expression| expression.get("counter"))
        else {
            continue;
        };
        let bytes = counter.get("bytes").and_then(Value::as_u64).unwrap_or(0);
        if let Some(key) = comment.strip_prefix("up_") {
            counters.entry(key.to_string()).or_default().upload = bytes;
        } else if let Some(key) = comment.strip_prefix("down_") {
            counters.entry(key.to_string()).or_default().download = bytes;
        }
    }
    Ok(counters)
}

fn monitor_loop() {
    let mut lan_interface = String::new();
    let mut clients = HashMap::<String, TrackedClient>::new();
    let mut previous_bytes = HashMap::<String, TrafficBytes>::new();
    let mut last_activity_at = HashMap::<String, u64>::new();
    let mut last_session_request_activity_at = HashMap::<String, u64>::new();
    let mut reported_mac_mismatches = HashSet::<String>::new();
    let mut chain_ready = false;

    loop {
        let configured_interface = network_config::active_network_config().lan_iface;
        if configured_interface != lan_interface {
            lan_interface = configured_interface;
            chain_ready = false;
            clients.clear();
            previous_bytes.clear();
            last_activity_at.clear();
            last_session_request_activity_at.clear();
            if let Ok(mut active) = ACTIVE_CUSTOMER_DEVICES.lock() {
                active.clear();
            }
            if let Ok(mut disconnected) = DEVICE_DISCONNECTED_AT.lock() {
                disconnected.clear();
            }
        }

        let settings = configured_settings();
        let now = db::current_timestamp();
        if lan_interface.is_empty() {
            eprintln!(
                "Customer Wi-Fi monitor is waiting for live OpenWrt customer-interface configuration"
            );
            thread::sleep(Duration::from_secs(settings.interval_seconds));
            continue;
        }
        let interface_available = Command::new("ip")
            .args(["link", "show", "dev", lan_interface.as_str()])
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        if !interface_available {
            eprintln!(
                "Customer Wi-Fi monitor is waiting for LAN interface {}",
                lan_interface
            );
            thread::sleep(Duration::from_secs(settings.interval_seconds));
            continue;
        }
        let sessions = match db::list_customer_sessions() {
            Ok(sessions) => sessions,
            Err(error) => {
                eprintln!("Customer Wi-Fi monitor could not list sessions: {error}");
                thread::sleep(Duration::from_secs(settings.interval_seconds));
                continue;
            }
        };
        let sessions_by_id: HashMap<String, Session> = sessions.iter().cloned().collect();

        let device_clients = match crate::utils::customer_identity::list_customer_device_clients() {
            Ok(clients) => clients,
            Err(error) => {
                eprintln!(
                    "Customer Wi-Fi monitor could not list registered device addresses: {error}"
                );
                thread::sleep(Duration::from_secs(settings.interval_seconds));
                continue;
            }
        };
        let desired = desired_clients(&sessions, &device_clients);

        // Compare the last authenticated IP/MAC observation with the gateway's
        // current neighbor cache. This is diagnostic only: ARP can be stale or
        // absent, so a mismatch is logged but never blocks or disconnects a user.
        let mut current_mac_mismatches = HashSet::new();
        for (key, client) in &desired {
            let Some(expected_mac) = client.mac.as_deref() else {
                continue;
            };
            let Some(observed_mac) = crate::utils::get_mac_from_ip::get_mac_from_ip(&client.ip)
            else {
                continue;
            };
            let observed_mac = observed_mac.replace('-', ":").to_ascii_lowercase();
            if observed_mac != expected_mac {
                let marker = format!("{key}:{observed_mac}");
                if reported_mac_mismatches.insert(marker.clone()) {
                    crate::debug_eprintln!(
                        "Customer IP/MAC mapping changed: ip={} expected_mac={} observed_mac={} device_key={}",
                        client.ip,
                        expected_mac,
                        observed_mac,
                        &key[..key.len().min(12)]
                    );
                }
                current_mac_mismatches.insert(marker);
            }
        }
        reported_mac_mismatches.retain(|marker| current_mac_mismatches.contains(marker));

        if !chain_ready || desired != clients {
            match rebuild_nft_rules(&lan_interface, &desired) {
                Ok(()) => {
                    // Rebuilding the rules resets their byte counters. Reset
                    // the inactivity baseline for every tracked client rather
                    // than risk a false disconnect from an unobserved sample.
                    for key in desired.keys() {
                        // Preserve each existing phone's inactivity clock when
                        // another phone joins or disconnects. Only a newly
                        // observed client receives a fresh baseline.
                        last_activity_at.entry(key.clone()).or_insert(now);
                    }
                    last_activity_at.retain(|key, _| desired.contains_key(key));
                    previous_bytes.clear();
                    clients = desired;
                    chain_ready = true;
                }
                Err(error) => {
                    eprintln!(
                        "Customer Wi-Fi monitor could not configure traffic counters: {error}"
                    );
                    chain_ready = false;
                    thread::sleep(Duration::from_secs(settings.interval_seconds));
                    continue;
                }
            }
        } else {
            match read_counter_snapshot() {
                Ok(counters) => {
                    if clients.keys().any(|key| !counters.contains_key(key)) {
                        eprintln!(
                            "Customer Wi-Fi monitor skipped an incomplete nftables counter sample"
                        );
                        thread::sleep(Duration::from_secs(settings.interval_seconds));
                        continue;
                    }
                    for (key, _client) in &clients {
                        let current = counters.get(key).copied().unwrap_or_default();
                        let previous = previous_bytes.entry(key.clone()).or_default();
                        let activity = traffic_increased(*previous, current);
                        *previous = current;

                        if activity {
                            last_activity_at.insert(key.clone(), now);
                            // Aggregate device activity into the shared session below.
                        }
                    }
                }
                Err(error) => {
                    // A failed counter read must never be interpreted as an
                    // idle device and must not start a disconnect grace period.
                    eprintln!("Customer Wi-Fi monitor skipped a failed counter sample: {error}");
                    thread::sleep(Duration::from_secs(settings.interval_seconds));
                    continue;
                }
            }
        }

        // Publish per-device activity separately from the aggregate session
        // state. A request from one phone must not make every phone appear active.
        let device_state_changes = publish_active_devices(
            &clients,
            &last_activity_at,
            now,
            settings.inactivity_timeout_seconds,
        );
        for session_id in device_state_changes {
            if let Err(error) =
                crate::utils::customer_identity::refresh_customer_session_authorization(&session_id)
            {
                eprintln!(
                    "Customer Wi-Fi monitor could not refresh per-device authorization for {session_id}: {error}"
                );
            }
        }

        for (session_id, request_at) in take_customer_request_activity() {
            let last = last_session_request_activity_at
                .entry(session_id)
                .or_insert(request_at);
            *last = (*last).max(request_at);
        }
        last_session_request_activity_at.retain(|_, last| {
            !inactivity_timeout_elapsed(*last, now, settings.inactivity_timeout_seconds)
        });

        let mut session_has_clients = HashSet::new();
        let mut session_has_active_device = HashSet::new();
        for (key, client) in &clients {
            session_has_clients.insert(client.session_id.clone());
            let last = last_activity_at.entry(key.clone()).or_insert(now);
            if !inactivity_timeout_elapsed(*last, now, settings.inactivity_timeout_seconds) {
                session_has_active_device.insert(client.session_id.clone());
            }
        }

        // An authenticated customer request keeps the aggregate session alive,
        // but does not mark every registered device individually active.
        for session_id in last_session_request_activity_at.keys() {
            session_has_clients.insert(session_id.clone());
            session_has_active_device.insert(session_id.clone());
        }

        // Any active registered device keeps the shared voucher session connected.
        for session_id in session_has_clients {
            let Some(session) = sessions_by_id.get(&session_id) else {
                continue;
            };
            if session.paused {
                continue;
            }
            let should_be_connected = session_has_active_device.contains(&session_id);
            if session.wifi_connected != should_be_connected {
                if let Err(error) = db::set_session_wifi_connected(&session_id, should_be_connected)
                {
                    eprintln!(
                        "Customer Wi-Fi monitor could not update shared session {session_id}: {error}"
                    );
                } else if !should_be_connected {
                    crate::debug_println!(
                        "Customer Wi-Fi inactivity detected: session={session_id}"
                    );
                }
            }
        }

        match db::auto_pause_disconnected_customer_sessions() {
            Ok(paused_sessions) => {
                for session_id in paused_sessions {
                    crate::debug_println!(
                        "Customer shared session automatically paused after disconnect grace: session={session_id}"
                    );
                    if let Err(error) =
                        crate::utils::customer_identity::refresh_customer_session_authorization(
                            &session_id,
                        )
                    {
                        eprintln!(
                            "Customer Wi-Fi monitor could not refresh authorization after automatic pause for {session_id}: {error}"
                        );
                    }
                }
            }
            Err(error) => {
                eprintln!(
                    "Customer Wi-Fi monitor could not auto-pause disconnected sessions: {error}"
                );
            }
        }

        thread::sleep(Duration::from_secs(settings.interval_seconds));
    }
}

/// Starts the low-frequency gateway traffic monitor on OpenWrt/Linux.
/// Windows development mode has no nftables forwarding chain to inspect.
pub fn start() {
    #[cfg(not(windows))]
    {
        thread::spawn(monitor_loop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_session_tracks_each_registered_device_ip() {
        let mut session = Session::new("Customer".to_string(), "192.168.1.10".to_string(), 1_000);
        session.remaining_seconds = 600;
        let sessions = vec![("shared-session".to_string(), session)];
        let devices = vec![
            (
                "key-one".to_string(),
                "logical-device-one".to_string(),
                "shared-session".to_string(),
                "192.168.1.10".to_string(),
                Some("02:00:00:00:00:10".to_string()),
            ),
            (
                "key-two".to_string(),
                "logical-device-two".to_string(),
                "shared-session".to_string(),
                "192.168.1.11".to_string(),
                Some("02:00:00:00:00:11".to_string()),
            ),
            (
                "key-three".to_string(),
                "logical-device-one".to_string(),
                "shared-session".to_string(),
                "192.168.1.12".to_string(),
                Some("02:00:00:00:00:12".to_string()),
            ),
        ];

        let clients = desired_clients(&sessions, &devices);
        assert_eq!(clients.len(), 3);
        assert!(
            clients
                .values()
                .all(|client| client.session_id == "shared-session")
        );
        assert!(clients.values().any(|client| client.ip == "192.168.1.10"));
        assert!(clients.values().any(|client| client.ip == "192.168.1.11"));
        assert!(clients.values().any(|client| client.ip == "192.168.1.12"));
        assert!(
            clients
                .values()
                .any(|client| client.logical_device_id.as_deref() == Some("logical-device-one"))
        );
        assert!(
            clients
                .values()
                .any(|client| client.logical_device_id.as_deref() == Some("logical-device-two"))
        );
    }

    #[test]
    fn active_device_checks_are_scoped_to_the_registered_physical_device() {
        let active = HashMap::from([(
            "shared-session".to_string(),
            HashSet::from(["device-one".to_string(), "device-two".to_string()]),
        )]);

        assert!(device_is_active_in(&active, "shared-session", "device-one"));
        assert!(!device_is_active_in(
            &active,
            "shared-session",
            "device-three"
        ));
        assert!(has_other_active_device_in(
            &active,
            "shared-session",
            Some("device-one")
        ));
        assert!(has_other_active_device_in(
            &active,
            "shared-session",
            Some("device-two")
        ));
        let only_device = HashMap::from([(
            "shared-session".to_string(),
            HashSet::from(["device-two".to_string()]),
        )]);
        assert!(!has_other_active_device_in(
            &only_device,
            "shared-session",
            Some("device-two")
        ));
        assert!(has_other_active_device_in(&active, "shared-session", None));
        assert!(!has_other_active_device_in(
            &active,
            "different-session",
            Some("device-one")
        ));
    }

    #[test]
    fn device_ip_shared_by_different_sessions_is_not_attributed() {
        let mut first = Session::new("First".to_string(), "192.168.1.10".to_string(), 1_000);
        let mut second = Session::new("Second".to_string(), "192.168.1.10".to_string(), 1_000);
        first.remaining_seconds = 600;
        second.remaining_seconds = 600;
        let sessions = vec![
            ("first-session".to_string(), first),
            ("second-session".to_string(), second),
        ];
        let devices = vec![
            (
                "key-one".to_string(),
                "logical-one".to_string(),
                "first-session".to_string(),
                "192.168.1.10".to_string(),
                None,
            ),
            (
                "key-two".to_string(),
                "logical-two".to_string(),
                "second-session".to_string(),
                "192.168.1.10".to_string(),
                None,
            ),
        ];

        assert!(desired_clients(&sessions, &devices).is_empty());
    }

    #[test]
    fn either_upload_or_download_activity_counts_as_reachable() {
        let zero = TrafficBytes::default();
        assert!(traffic_increased(
            zero,
            TrafficBytes {
                upload: 128,
                download: 0
            }
        ));
        assert!(traffic_increased(
            zero,
            TrafficBytes {
                upload: 0,
                download: 256
            }
        ));
        assert!(!traffic_increased(zero, zero));
    }

    #[test]
    fn counter_reset_is_not_treated_as_an_idle_sample() {
        assert!(traffic_increased(
            TrafficBytes {
                upload: 500,
                download: 900
            },
            TrafficBytes {
                upload: 0,
                download: 0
            }
        ));
    }

    #[test]
    fn no_traffic_detection_delay_is_independent_of_the_disconnect_grace() {
        assert!(!inactivity_timeout_elapsed(1_000, 1_119, 120));
        assert!(inactivity_timeout_elapsed(1_000, 1_120, 120));
        assert!(!inactivity_timeout_elapsed(1_000, 1_500, 600));
    }

    #[test]
    fn detection_delay_must_be_at_least_two_samples() {
        assert!(validate_settings(15, 120).is_ok());
        assert!(validate_settings(60, 120).is_ok());
        assert!(validate_settings(15, 20).is_err());
        assert!(validate_settings(4, 120).is_err());
        assert!(validate_settings(15, 901).is_err());
    }
}

fn traffic_increased(previous: TrafficBytes, current: TrafficBytes) -> bool {
    current.upload > previous.upload
        || current.download > previous.download
        || current.upload < previous.upload
        || current.download < previous.download
}

fn inactivity_timeout_elapsed(last_activity_at: u64, now: u64, timeout_seconds: u64) -> bool {
    now.saturating_sub(last_activity_at) >= timeout_seconds
}

#[cfg(test)]
mod per_device_disconnect_grace_tests {
    use super::{TrackedClient, device_disconnected_at, publish_active_devices};
    use std::collections::HashMap;

    #[test]
    fn active_browser_path_prevents_logical_device_disconnect_and_restarts_grace() {
        use super::is_device_active;

        let session_id = "logical-aggregate-session";
        let logical_device_id = "logical-aggregate-device";
        let first = "logical-aggregate-browser-one";
        let second = "logical-aggregate-browser-two";
        let clients = HashMap::from([
            (
                first.to_string(),
                TrackedClient {
                    session_id: session_id.to_string(),
                    logical_device_id: Some(logical_device_id.to_string()),
                    ip: "10.0.0.51".to_string(),
                    mac: None,
                },
            ),
            (
                second.to_string(),
                TrackedClient {
                    session_id: session_id.to_string(),
                    logical_device_id: Some(logical_device_id.to_string()),
                    ip: "10.0.0.52".to_string(),
                    mac: None,
                },
            ),
        ]);

        let activity = HashMap::from([
            (first.to_string(), 1_000_u64),
            (second.to_string(), 1_110_u64),
        ]);
        publish_active_devices(&clients, &activity, 1_120, 120);
        assert!(is_device_active(session_id, logical_device_id));
        assert_eq!(device_disconnected_at(session_id, logical_device_id), None);

        let idle_activity = HashMap::from([
            (first.to_string(), 1_000_u64),
            (second.to_string(), 1_000_u64),
        ]);
        publish_active_devices(&clients, &idle_activity, 1_300, 120);
        assert!(!is_device_active(session_id, logical_device_id));
        assert_eq!(
            device_disconnected_at(session_id, logical_device_id),
            Some(1_300)
        );
    }

    #[test]
    fn one_phone_disconnecting_does_not_mark_the_other_phone_disconnected() {
        use super::is_device_active;

        let session_id = "shared-two-phone-session";
        let phone_a = "shared-two-phone-a";
        let phone_b = "shared-two-phone-b";
        let clients = HashMap::from([
            (
                "shared-two-phone-counter-a".to_string(),
                TrackedClient {
                    session_id: session_id.to_string(),
                    logical_device_id: Some(phone_a.to_string()),
                    ip: "10.0.0.61".to_string(),
                    mac: None,
                },
            ),
            (
                "shared-two-phone-counter-b".to_string(),
                TrackedClient {
                    session_id: session_id.to_string(),
                    logical_device_id: Some(phone_b.to_string()),
                    ip: "10.0.0.62".to_string(),
                    mac: None,
                },
            ),
        ]);
        let activity = HashMap::from([
            ("shared-two-phone-counter-a".to_string(), 1_000_u64),
            ("shared-two-phone-counter-b".to_string(), 1_110_u64),
        ]);

        let changed = publish_active_devices(&clients, &activity, 1_120, 120);
        assert!(changed.contains(session_id));
        assert!(!is_device_active(session_id, phone_a));
        assert!(is_device_active(session_id, phone_b));
        assert_eq!(device_disconnected_at(session_id, phone_a), Some(1_120));
        assert_eq!(device_disconnected_at(session_id, phone_b), None);
    }

    #[test]
    fn authenticated_reconnect_marks_only_the_matching_phone_active() {
        use super::{
            is_device_active, record_device_activity, set_device_recovery_state_for_test,
        };

        let session_id = "authenticated-reconnect-session";
        let phone_a = "authenticated-reconnect-phone-a";
        let phone_b = "authenticated-reconnect-phone-b";
        set_device_recovery_state_for_test(session_id, phone_a, false, Some(1_000));
        set_device_recovery_state_for_test(session_id, phone_b, false, Some(1_000));

        record_device_activity(session_id, phone_a);

        assert!(is_device_active(session_id, phone_a));
        assert!(!is_device_active(session_id, phone_b));
        assert_eq!(device_disconnected_at(session_id, phone_a), None);
        assert_eq!(device_disconnected_at(session_id, phone_b), Some(1_000));
    }

    #[test]
    fn device_disconnect_timestamp_is_stable_until_gateway_traffic_returns() {
        let session_id = "per-device-grace-test-session";
        let logical_device_id = "per-device-grace-test-key";
        let counter_key = "per-device-grace-counter";
        let clients = HashMap::from([(
            counter_key.to_string(),
            TrackedClient {
                session_id: session_id.to_string(),
                logical_device_id: Some(logical_device_id.to_string()),
                ip: "10.0.0.50".to_string(),
                mac: None,
            },
        )]);

        let mut activity = HashMap::from([(counter_key.to_string(), 1_000_u64)]);
        publish_active_devices(&clients, &activity, 1_120, 120);
        assert_eq!(
            device_disconnected_at(session_id, logical_device_id),
            Some(1_120)
        );

        publish_active_devices(&clients, &activity, 1_135, 120);
        assert_eq!(
            device_disconnected_at(session_id, logical_device_id),
            Some(1_120),
            "repeated idle samples must not restart the grace period"
        );

        activity.insert(counter_key.to_string(), 1_140);
        publish_active_devices(&clients, &activity, 1_140, 120);
        assert_eq!(
            device_disconnected_at(session_id, logical_device_id),
            None,
            "gateway traffic must clear the previous disconnect timestamp"
        );
    }
}
