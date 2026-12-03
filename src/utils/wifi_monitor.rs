use crate::utils::db::{self, Session};
use crate::utils::network_config;
use redb::ReadableDatabase;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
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

static CUSTOMER_REQUEST_ACTIVITY: LazyLock<Mutex<HashMap<String, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WifiDetectionSettings {
    pub interval_seconds: u64,
    pub inactivity_timeout_seconds: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TrackedClient {
    session_id: String,
    ip: String,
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
            .filter(|value| (*min..=*max).contains(value))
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
        inactivity_timeout_seconds: inactivity_timeout_seconds
            .min(MAX_INACTIVITY_TIMEOUT_SECONDS),
    }
}

pub fn validate_settings(interval_seconds: u64, timeout_seconds: u64) -> Result<(), String> {
    if !(MIN_INTERVAL_SECONDS..=MAX_INTERVAL_SECONDS).contains(&interval_seconds) {
        return Err("Traffic check interval must be between 5 and 60 seconds".to_string());
    }
    if !(MIN_INACTIVITY_TIMEOUT_SECONDS..=MAX_INACTIVITY_TIMEOUT_SECONDS)
        .contains(&timeout_seconds)
    {
        return Err("No-traffic detection delay must be between 60 and 900 seconds".to_string());
    }
    if timeout_seconds < interval_seconds.saturating_mul(2) {
        return Err("No-traffic detection delay must be at least twice the traffic check interval".to_string());
    }
    Ok(())
}

/// Records a real authenticated customer HTTP request. Browser WebSocket
/// connects and closes deliberately do not call this function.
pub fn record_customer_activity(session_id: &str) {
    if let Ok(mut activity) = CUSTOMER_REQUEST_ACTIVITY.lock() {
        activity.insert(session_id.to_string(), db::current_timestamp());
    }
}

fn take_customer_request_activity() -> HashMap<String, u64> {
    CUSTOMER_REQUEST_ACTIVITY
        .lock()
        .map(|mut activity| std::mem::take(&mut *activity))
        .unwrap_or_default()
}

fn session_key(session_id: &str) -> String {
    let digest = Sha256::digest(session_id.as_bytes());
    let mut key = String::with_capacity(64);
    for byte in digest.iter() {
        key.push_str(&format!("{byte:02x}"));
    }
    key
}

fn desired_clients(sessions: &[(String, Session)]) -> HashMap<String, TrackedClient> {
    let mut ip_counts = HashMap::<String, usize>::new();
    for (_, session) in sessions {
        if session.paused || session.remaining_seconds == 0 || session.expired_at.is_some() {
            continue;
        }
        if let Ok(ip) = session.ip.parse::<Ipv4Addr>() {
            *ip_counts.entry(ip.to_string()).or_default() += 1;
        }
    }

    sessions
        .iter()
        .filter_map(|(session_id, session)| {
            if session.paused || session.remaining_seconds == 0 || session.expired_at.is_some() {
                return None;
            }
            let ip = session.ip.parse::<Ipv4Addr>().ok()?.to_string();
            // Never attribute one device's traffic to multiple sessions when
            // a stale session and a current lease temporarily share an IP.
            if ip_counts.get(&ip) != Some(&1) {
                return None;
            }
            let key = session_key(session_id);
            Some((
                key,
                TrackedClient {
                    session_id: session_id.clone(),
                    ip,
                },
            ))
        })
        .collect()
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
    let output = child.wait_with_output().map_err(|error| error.to_string())?;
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
    let lan_interface = network_config::active_network_config().lan_iface;
    let mut clients = HashMap::<String, TrackedClient>::new();
    let mut previous_bytes = HashMap::<String, TrafficBytes>::new();
    let mut last_activity_at = HashMap::<String, u64>::new();
    let mut chain_ready = false;

    loop {
        let settings = configured_settings();
        let now = db::current_timestamp();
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

        let desired = desired_clients(&sessions);
        if !chain_ready || desired != clients {
            match rebuild_nft_rules(&lan_interface, &desired) {
                Ok(()) => {
                    // Rebuilding the rules resets their byte counters. Reset
                    // the inactivity baseline for every tracked client rather
                    // than risk a false disconnect from an unobserved sample.
                    for key in desired.keys() {
                        last_activity_at.insert(key.clone(), now);
                    }
                    last_activity_at.retain(|key, _| desired.contains_key(key));
                    previous_bytes.clear();
                    clients = desired;
                    chain_ready = true;
                }
                Err(error) => {
                    eprintln!("Customer Wi-Fi monitor could not configure traffic counters: {error}");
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
                    for (key, client) in &clients {
                        let current = counters.get(key).copied().unwrap_or_default();
                        let previous = previous_bytes.entry(key.clone()).or_default();
                        let activity = traffic_increased(*previous, current);
                        *previous = current;

                        if activity {
                            last_activity_at.insert(key.clone(), now);
                            if sessions_by_id
                                .get(&client.session_id)
                                .is_some_and(|session| !session.wifi_connected)
                            {
                                if let Err(error) =
                                    db::set_session_wifi_connected(&client.session_id, true)
                                {
                                    eprintln!(
                                        "Customer Wi-Fi monitor could not restore session {}: {error}",
                                        client.session_id
                                    );
                                }
                            }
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

        let request_activity = take_customer_request_activity();
        for (key, client) in &clients {
            let Some(session) = sessions_by_id.get(&client.session_id) else {
                continue;
            };
            if let Some(request_at) = request_activity.get(&client.session_id) {
                let last = last_activity_at.entry(key.clone()).or_insert(now);
                if *request_at > *last {
                    *last = *request_at;
                    if !session.wifi_connected {
                        if let Err(error) =
                            db::set_session_wifi_connected(&client.session_id, true)
                        {
                            eprintln!(
                                "Customer request could not restore Wi-Fi session {}: {error}",
                                client.session_id
                            );
                        }
                    }
                }
            }

            let last_activity = last_activity_at.entry(key.clone()).or_insert(now);
            if !session.paused
                && session.wifi_connected
                && inactivity_timeout_elapsed(
                    *last_activity,
                    now,
                    settings.inactivity_timeout_seconds,
                )
            {
                if let Err(error) = db::set_session_wifi_connected(&client.session_id, false) {
                    eprintln!(
                        "Customer Wi-Fi monitor could not mark session {} disconnected: {error}",
                        client.session_id
                    );
                } else {
                    crate::debug_println!(
                        "Customer Wi-Fi inactivity detected: session={} ip={} idle_seconds={}",
                        client.session_id,
                        client.ip,
                        now.saturating_sub(*last_activity)
                    );
                }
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
