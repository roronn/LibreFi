use super::auth::parse_admin_payload;
use crate::network::server::{Request, Response, Server};
use redb::{ReadableDatabase, ReadableTable};
use serde::{Deserialize, Serialize};
#[cfg(not(windows))]
use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static APP_STARTED: OnceLock<Instant> = OnceLock::new();
static CPU_SNAPSHOT: OnceLock<Mutex<Option<(u64, u64)>>> = OnceLock::new();
static TELEMETRY_CPU_SNAPSHOT: OnceLock<Mutex<Option<(u64, u64)>>> = OnceLock::new();
static TELEMETRY_STARTED: OnceLock<()> = OnceLock::new();

const TELEMETRY_INTERVAL_SECONDS: u64 = 60;
const TELEMETRY_RETENTION_SECONDS: u64 = 120 * 24 * 60 * 60;
const TELEMETRY_MAX_RESPONSE_POINTS: usize = 2_000;

#[derive(Serialize)]
struct Capacity {
    total_bytes: u64,
    used_bytes: u64,
    available_bytes: u64,
    used_pct: f64,
}

#[derive(Serialize, Deserialize, Clone)]
struct TelemetrySample {
    sampled_at: u64,
    cpu_used_pct: Option<f64>,
    ram_used_pct: Option<f64>,
    storage_used_pct: Option<f64>,
}

#[derive(Deserialize)]
struct TelemetryQuery {
    start: u64,
    end: u64,
}

#[derive(Serialize)]
struct TelemetryReport {
    ok: bool,
    start: u64,
    end: u64,
    retention_days: u64,
    sample_interval_seconds: u64,
    points: Vec<TelemetrySample>,
}

#[derive(Serialize)]
struct NetworkHealth {
    wan_interface: Option<String>,
    wan_link: String,
    internet_reachable: bool,
}

#[derive(Serialize)]
struct HealthReport {
    ok: bool,
    sampled_at: u64,
    server_status: &'static str,
    app_uptime_seconds: u64,
    system_uptime_seconds: Option<u64>,
    cpu_used_pct: Option<f64>,
    ram: Option<Capacity>,
    storage: Option<Capacity>,
    database_status: &'static str,
    network: NetworkHealth,
}

pub fn initialize() {
    let _ = APP_STARTED.set(Instant::now());
    if TELEMETRY_STARTED.set(()).is_err() {
        return;
    }

    let now = crate::utils::db::current_timestamp();
    if let Err(error) = prune_expired_telemetry(now) {
        eprintln!("System telemetry startup cleanup failed: {error}");
    }

    let initial_sample = collect_telemetry_sample();
    if let Err(error) = save_telemetry_sample(&initial_sample) {
        eprintln!("Initial system telemetry sample failed: {error}");
    }

    if let Err(error) = std::thread::Builder::new()
        .name("system-telemetry".to_string())
        .spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(TELEMETRY_INTERVAL_SECONDS));
                let sample = collect_telemetry_sample();
                if let Err(error) = save_telemetry_sample(&sample) {
                    eprintln!("System telemetry sample failed: {error}");
                }
            }
        })
    {
        eprintln!("Unable to start system telemetry collector: {error}");
    }
}

fn app_uptime_seconds() -> u64 {
    APP_STARTED.get_or_init(Instant::now).elapsed().as_secs()
}

fn capacity(total: u64, available: u64) -> Capacity {
    let available = available.min(total);
    let used = total.saturating_sub(available);
    Capacity {
        total_bytes: total,
        used_bytes: used,
        available_bytes: available,
        used_pct: if total == 0 {
            0.0
        } else {
            (used as f64 / total as f64) * 100.0
        },
    }
}

#[cfg(not(windows))]
fn cpu_used_pct_from_snapshot(source: &OnceLock<Mutex<Option<(u64, u64)>>>) -> Option<f64> {
    let contents = fs::read_to_string("/proc/stat").ok()?;
    let line = contents.lines().find(|line| line.starts_with("cpu "))?;
    let values: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .map(str::parse::<u64>)
        .collect::<Result<_, _>>()
        .ok()?;
    if values.len() < 4 {
        return None;
    }
    let total = values.iter().copied().sum::<u64>();
    let idle = values[3].saturating_add(values.get(4).copied().unwrap_or(0));
    let snapshot = source.get_or_init(|| Mutex::new(None));
    let mut previous = snapshot.lock().ok()?;
    let current = (total, idle);
    let result = (*previous).and_then(|(old_total, old_idle)| {
        let total_delta = total.saturating_sub(old_total);
        let idle_delta = idle.saturating_sub(old_idle);
        (total_delta > 0).then(|| {
            (100.0 * total_delta.saturating_sub(idle_delta) as f64 / total_delta as f64)
                .clamp(0.0, 100.0)
        })
    });
    *previous = Some(current);
    result
}

#[cfg(not(windows))]
fn cpu_used_pct() -> Option<f64> {
    cpu_used_pct_from_snapshot(&CPU_SNAPSHOT)
}

#[cfg(not(windows))]
fn telemetry_cpu_used_pct() -> Option<f64> {
    cpu_used_pct_from_snapshot(&TELEMETRY_CPU_SNAPSHOT)
}

#[cfg(not(windows))]
fn memory_capacity() -> Option<Capacity> {
    let contents = fs::read_to_string("/proc/meminfo").ok()?;
    let mut total_kb = None;
    let mut available_kb = None;
    let mut free_kb = None;
    for line in contents.lines() {
        let (key, value) = line.split_once(':')?;
        let kb = value.split_whitespace().next()?.parse::<u64>().ok()?;
        match key {
            "MemTotal" => total_kb = Some(kb),
            "MemAvailable" => available_kb = Some(kb),
            "MemFree" => free_kb = Some(kb),
            _ => {}
        }
    }
    let total = total_kb?.saturating_mul(1024);
    let available = available_kb.or(free_kb)?.saturating_mul(1024);
    Some(capacity(total, available))
}

#[cfg(not(windows))]
fn storage_capacity() -> Option<Capacity> {
    // OpenWrt's writable overlay is the important capacity to monitor.
    let output = std::process::Command::new("df")
        .args(["-Pk", "/overlay"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .or_else(|| {
            std::process::Command::new("df")
                .args(["-Pk", "/"])
                .output()
                .ok()
        })?;
    let text = String::from_utf8_lossy(&output.stdout);
    let row = text.lines().last()?.split_whitespace().collect::<Vec<_>>();
    if row.len() < 4 {
        return None;
    }
    let total = row[1].parse::<u64>().ok()?.saturating_mul(1024);
    let used = row[2].parse::<u64>().ok()?.saturating_mul(1024);
    let available = row[3].parse::<u64>().ok()?.saturating_mul(1024);
    let _reported_used = used;
    Some(capacity(total, available))
}

#[cfg(not(windows))]
fn system_uptime_seconds() -> Option<u64> {
    fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[cfg(not(windows))]
fn default_route_interface() -> Option<String> {
    let contents = fs::read_to_string("/proc/net/route").ok()?;
    contents.lines().skip(1).find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 || fields[1] != "00000000" {
            return None;
        }
        let flags = u16::from_str_radix(fields[3], 16).ok()?;
        (flags & 1 != 0).then(|| fields[0].to_string())
    })
}

#[cfg(not(windows))]
fn wan_link_status(interface: Option<&str>) -> String {
    let Some(interface) = interface else {
        return "no_default_route".to_string();
    };
    let state_path = format!("/sys/class/net/{interface}/operstate");
    match fs::read_to_string(state_path)
        .ok()
        .map(|s| s.trim().to_string())
        .as_deref()
    {
        Some("up") => "up".to_string(),
        Some("down") => "down".to_string(),
        Some("unknown") => {
            let carrier_path = format!("/sys/class/net/{interface}/carrier");
            match fs::read_to_string(carrier_path)
                .ok()
                .map(|s| s.trim().to_string())
                .as_deref()
            {
                Some("1") => "up".to_string(),
                Some("0") => "down".to_string(),
                _ => "unknown".to_string(),
            }
        }
        _ => "unknown".to_string(),
    }
}

#[cfg(windows)]
struct WindowsMetrics {
    cpu_used_pct: Option<f64>,
    ram: Option<Capacity>,
    storage: Option<Capacity>,
    system_uptime_seconds: Option<u64>,
    wan_interface: Option<String>,
}

#[cfg(windows)]
fn windows_metrics() -> Option<WindowsMetrics> {
    let script = r#"$os=Get-CimInstance Win32_OperatingSystem; $cpu=(Get-CimInstance Win32_Processor | Measure-Object -Property LoadPercentage -Average).Average; $d=Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='C:'"; $route=Get-NetRoute -DestinationPrefix '0.0.0.0/0' -ErrorAction SilentlyContinue | Sort-Object RouteMetric | Select-Object -First 1; [pscustomobject]@{cpu=$cpu;ram_total=[uint64]$os.TotalVisibleMemorySize*1024;ram_free=[uint64]$os.FreePhysicalMemory*1024;disk_total=[uint64]$d.Size;disk_free=[uint64]$d.FreeSpace;uptime=[uint64]((Get-Date)-$os.LastBootUpTime).TotalSeconds;iface=$route.InterfaceAlias} | ConvertTo-Json -Compress"#;
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let number = |key: &str| value.get(key).and_then(|v| v.as_f64());
    let integer = |key: &str| value.get(key).and_then(|v| v.as_u64());
    Some(WindowsMetrics {
        cpu_used_pct: number("cpu"),
        ram: Some(capacity(integer("ram_total")?, integer("ram_free")?)),
        storage: Some(capacity(integer("disk_total")?, integer("disk_free")?)),
        system_uptime_seconds: integer("uptime"),
        wan_interface: value
            .get("iface")
            .and_then(|v| v.as_str())
            .map(str::to_string),
    })
}

fn internet_reachable() -> bool {
    let address = SocketAddr::from(([1, 1, 1, 1], 443));
    TcpStream::connect_timeout(&address, Duration::from_millis(800)).is_ok()
}

fn database_status() -> &'static str {
    if crate::utils::db::get_db().begin_read().is_ok() {
        "available"
    } else {
        "unavailable"
    }
}

fn build_report() -> HealthReport {
    #[cfg(not(windows))]
    let (cpu, ram, storage, system_uptime, wan_interface, wan_link) = {
        let interface = default_route_interface();
        let link = wan_link_status(interface.as_deref());
        (
            cpu_used_pct(),
            memory_capacity(),
            storage_capacity(),
            system_uptime_seconds(),
            interface,
            link,
        )
    };

    #[cfg(windows)]
    let (cpu, ram, storage, system_uptime, wan_interface, wan_link) = {
        let metrics = windows_metrics();
        let interface = metrics.as_ref().and_then(|m| m.wan_interface.clone());
        let link = (if interface.is_some() {
            "route_available"
        } else {
            "unknown"
        })
        .to_string();
        (
            metrics.as_ref().and_then(|m| m.cpu_used_pct),
            metrics
                .as_ref()
                .and_then(|m| m.ram.as_ref())
                .map(|m| Capacity {
                    total_bytes: m.total_bytes,
                    used_bytes: m.used_bytes,
                    available_bytes: m.available_bytes,
                    used_pct: m.used_pct,
                }),
            metrics
                .as_ref()
                .and_then(|m| m.storage.as_ref())
                .map(|m| Capacity {
                    total_bytes: m.total_bytes,
                    used_bytes: m.used_bytes,
                    available_bytes: m.available_bytes,
                    used_pct: m.used_pct,
                }),
            metrics.and_then(|m| m.system_uptime_seconds),
            interface,
            link,
        )
    };

    HealthReport {
        ok: true,
        sampled_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        server_status: "online",
        app_uptime_seconds: app_uptime_seconds(),
        system_uptime_seconds: system_uptime,
        cpu_used_pct: cpu,
        ram,
        storage,
        database_status: database_status(),
        network: NetworkHealth {
            wan_interface,
            wan_link,
            internet_reachable: internet_reachable(),
        },
    }
}

fn collect_telemetry_sample() -> TelemetrySample {
    #[cfg(not(windows))]
    let (cpu, ram, storage) = (
        telemetry_cpu_used_pct(),
        memory_capacity().map(|value| value.used_pct),
        storage_capacity().map(|value| value.used_pct),
    );

    #[cfg(windows)]
    let (cpu, ram, storage) = {
        let metrics = windows_metrics();
        (
            metrics.as_ref().and_then(|value| value.cpu_used_pct),
            metrics
                .as_ref()
                .and_then(|value| value.ram.as_ref())
                .map(|value| value.used_pct),
            metrics
                .as_ref()
                .and_then(|value| value.storage.as_ref())
                .map(|value| value.used_pct),
        )
    };

    TelemetrySample {
        sampled_at: crate::utils::db::current_timestamp(),
        cpu_used_pct: cpu,
        ram_used_pct: ram,
        storage_used_pct: storage,
    }
}

fn prune_expired_telemetry(now: u64) -> Result<usize, String> {
    let cutoff = now.saturating_sub(TELEMETRY_RETENTION_SECONDS);
    let txn = crate::utils::db::get_db()
        .begin_write()
        .map_err(|error| error.to_string())?;
    let removed = {
        let mut table = txn
            .open_table(crate::utils::db::SYSTEM_TELEMETRY_TABLE)
            .map_err(|error| error.to_string())?;
        let expired = {
            let range = table.range(..cutoff).map_err(|error| error.to_string())?;
            range
                .map(|entry| {
                    entry
                        .map(|(key, _)| key.value())
                        .map_err(|error| error.to_string())
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        for timestamp in &expired {
            table
                .remove(*timestamp)
                .map_err(|error| error.to_string())?;
        }
        expired.len()
    };
    txn.commit().map_err(|error| error.to_string())?;
    Ok(removed)
}

fn save_telemetry_sample(sample: &TelemetrySample) -> Result<(), String> {
    let cutoff = sample
        .sampled_at
        .saturating_sub(TELEMETRY_RETENTION_SECONDS);
    let encoded = serde_json::to_string(sample).map_err(|error| error.to_string())?;
    let txn = crate::utils::db::get_db()
        .begin_write()
        .map_err(|error| error.to_string())?;
    {
        let mut table = txn
            .open_table(crate::utils::db::SYSTEM_TELEMETRY_TABLE)
            .map_err(|error| error.to_string())?;
        table
            .insert(sample.sampled_at, encoded.as_str())
            .map_err(|error| error.to_string())?;
        let expired = {
            let range = table.range(..cutoff).map_err(|error| error.to_string())?;
            range
                .map(|entry| {
                    entry
                        .map(|(key, _)| key.value())
                        .map_err(|error| error.to_string())
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        for timestamp in expired {
            table.remove(timestamp).map_err(|error| error.to_string())?;
        }
    }
    txn.commit().map_err(|error| error.to_string())
}

fn downsample_telemetry(points: Vec<TelemetrySample>) -> Vec<TelemetrySample> {
    if points.len() <= TELEMETRY_MAX_RESPONSE_POINTS {
        return points;
    }
    let stride = points.len().div_ceil(TELEMETRY_MAX_RESPONSE_POINTS);
    let last_index = points.len() - 1;
    points
        .into_iter()
        .enumerate()
        .filter_map(|(index, point)| (index % stride == 0 || index == last_index).then_some(point))
        .collect()
}

fn read_telemetry_range(start: u64, end: u64) -> Result<Vec<TelemetrySample>, String> {
    let txn = crate::utils::db::get_db()
        .begin_read()
        .map_err(|error| error.to_string())?;
    let table = txn
        .open_table(crate::utils::db::SYSTEM_TELEMETRY_TABLE)
        .map_err(|error| error.to_string())?;
    let mut points = Vec::new();
    let range = table
        .range(start..=end)
        .map_err(|error| error.to_string())?;
    for entry in range {
        let (_, value) = entry.map_err(|error| error.to_string())?;
        let sample = serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
        points.push(sample);
    }
    Ok(downsample_telemetry(points))
}

fn handle_telemetry_request(req: &Request, res: &mut Response) {
    let payload = match parse_admin_payload(req) {
        Ok(value) => value,
        Err((status, body)) => {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }
    };
    let query: TelemetryQuery = match serde_json::from_str(&payload) {
        Ok(value) => value,
        Err(_) => {
            res.status = 400;
            res.body = br#"{"error":"Invalid telemetry date range"}"#.to_vec();
            res.content_type = "application/json".to_string();
            return;
        }
    };
    let now = crate::utils::db::current_timestamp();
    if query.start > query.end {
        res.status = 400;
        res.body = br#"{"error":"Start date must be before end date"}"#.to_vec();
        res.content_type = "application/json".to_string();
        return;
    }

    let start = query
        .start
        .max(now.saturating_sub(TELEMETRY_RETENTION_SECONDS));
    let end = query.end.min(now);
    let points = if start <= end {
        match read_telemetry_range(start, end) {
            Ok(value) => value,
            Err(error) => {
                eprintln!("Unable to read system telemetry: {error}");
                res.status = 500;
                res.body = br#"{"error":"Unable to read system telemetry"}"#.to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        }
    } else {
        Vec::new()
    };
    let report = TelemetryReport {
        ok: true,
        start,
        end,
        retention_days: 120,
        sample_interval_seconds: TELEMETRY_INTERVAL_SECONDS,
        points,
    };
    res.status = 200;
    res.body = serde_json::to_vec(&report).unwrap_or_else(|_| br#"{"ok":false}"#.to_vec());
    res.content_type = "application/json".to_string();
    res.headers
        .insert("Cache-Control".to_string(), "no-store".to_string());
}

pub fn handle_system_health(server: &mut Server) {
    server.get(
        "/api/admin/system-health/telemetry",
        |req: &Request, res: &mut Response| handle_telemetry_request(req, res),
    );
    server.get(
        "/api/admin/system-health",
        |req: &Request, res: &mut Response| {
            if let Err((status, body)) = parse_admin_payload(req) {
                res.status = status;
                res.body = body;
                res.content_type = "application/json".to_string();
                return;
            }
            res.status = 200;
            res.body =
                serde_json::to_vec(&build_report()).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
            res.content_type = "application/json".to_string();
            res.headers
                .insert("Cache-Control".to_string(), "no-store".to_string());
        },
    );
}

#[cfg(test)]
mod tests {
    use super::capacity;

    #[test]
    fn capacity_values_are_bounded_and_calculated() {
        let value = capacity(100, 25);
        assert_eq!(value.used_bytes, 75);
        assert_eq!(value.available_bytes, 25);
        assert_eq!(value.used_pct, 75.0);
        let empty = capacity(0, 0);
        assert_eq!(empty.used_pct, 0.0);
    }
}
