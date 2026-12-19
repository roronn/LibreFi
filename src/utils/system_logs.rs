use crate::utils::db::{SYSTEM_LOGS_TABLE, current_timestamp, get_db};
use redb::{ReadableDatabase, ReadableTable};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
    sync::{Mutex, OnceLock},
};
pub const RETENTION_SECONDS: u64 = 120 * 24 * 60 * 60;
static NEXT_KEY: AtomicU64 = AtomicU64::new(0);
static RECENT: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemLogEntry {
    pub timestamp: u64,
    pub severity: String,
    pub category: String,
    pub event: String,
    pub component: String,
    pub result: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}
pub fn log_event(
    severity: &str,
    category: &str,
    event: &str,
    component: &str,
    result: &str,
    message: &str,
    context: Option<&str>,
) {
    if !matches!(severity, "Info" | "Warning" | "Error" | "Critical") {
        return;
    }
    let now = current_timestamp();
    let signature = format!("{severity}|{category}|{event}|{component}|{result}|{message}");
    if severity != "Info" {
        if let Ok(mut seen) = RECENT.get_or_init(|| Mutex::new(HashMap::new())).lock() {
            if seen
                .get(&signature)
                .is_some_and(|last| now.saturating_sub(*last) < 60)
            {
                return;
            }
            if seen.len() >= 512 {
                seen.retain(|_, last| now.saturating_sub(*last) < 60);
                if seen.len() >= 512 {
                    seen.clear();
                }
            }
            seen.insert(signature, now);
        }
    }
    let entry = SystemLogEntry {
        timestamp: now,
        severity: severity.into(),
        category: category.chars().take(40).collect(),
        event: event.chars().take(80).collect(),
        component: component.chars().take(80).collect(),
        result: result.chars().take(40).collect(),
        message: message.chars().take(500).collect(),
        context: context.map(|v| v.chars().take(1200).collect()),
    };
    let Ok(json) = serde_json::to_string(&entry) else {
        return;
    };
    let Ok(txn) = get_db().begin_write() else {
        return;
    };
    {
        let Ok(mut table) = txn.open_table(SYSTEM_LOGS_TABLE) else {
            return;
        };
        let cutoff = now.saturating_sub(RETENTION_SECONDS);
        let mut expired = Vec::new();
        if let Ok(iter) = table.iter() {
            for item in iter.flatten() {
                let (k, _) = item;
                if k.value() / 1_000_000 < cutoff {
                    expired.push(k.value());
                }
            }
        }
        for key in expired {
            let _ = table.remove(key);
        }
        let key = now
            .saturating_mul(1_000_000)
            .saturating_add(NEXT_KEY.fetch_add(1, Ordering::Relaxed) % 1_000_000);
        if table.insert(key, json.as_str()).is_err() {
            return;
        }
    }
    let _ = txn.commit();
}
pub fn prune_expired() -> Result<usize, String> {
    let cutoff = current_timestamp().saturating_sub(RETENTION_SECONDS);
    let txn = get_db().begin_write().map_err(|e| e.to_string())?;
    let mut keys = Vec::new();
    {
        let table = txn
            .open_table(SYSTEM_LOGS_TABLE)
            .map_err(|e| e.to_string())?;
        for item in table.iter().map_err(|e| e.to_string())? {
            let (k, _) = item.map_err(|e| e.to_string())?;
            if k.value() / 1_000_000 < cutoff {
                keys.push(k.value());
            }
        }
    }
    {
        let mut table = txn
            .open_table(SYSTEM_LOGS_TABLE)
            .map_err(|e| e.to_string())?;
        for key in &keys {
            table.remove(*key).map_err(|e| e.to_string())?;
        }
    }
    txn.commit().map_err(|e| e.to_string())?;
    Ok(keys.len())
}
pub fn list_logs(
    severity: Option<&str>,
    category: Option<&str>,
    search: Option<&str>,
    start: Option<u64>,
    end: Option<u64>,
    before: Option<u64>,
    limit: usize,
) -> Result<Vec<SystemLogEntry>, String> {
    let cutoff = current_timestamp().saturating_sub(RETENTION_SECONDS);
    let txn = get_db().begin_read().map_err(|e| e.to_string())?;
    let table = txn
        .open_table(SYSTEM_LOGS_TABLE)
        .map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    for item in table.iter().map_err(|e| e.to_string())? {
        let (k, v) = item.map_err(|e| e.to_string())?;
        if k.value() / 1_000_000 < cutoff
            || start.is_some_and(|v| k.value() / 1_000_000 < v)
            || end.is_some_and(|v| k.value() / 1_000_000 > v)
            || before.is_some_and(|c| k.value() >= c)
        {
            continue;
        }
        let e: SystemLogEntry = serde_json::from_str(v.value()).map_err(|e| e.to_string())?;
        if severity.is_some_and(|s| s != "All" && !e.severity.eq_ignore_ascii_case(s)) {
            continue;
        }
        if category.is_some_and(|s| s != "All" && !e.category.eq_ignore_ascii_case(s)) {
            continue;
        }
        if search.is_some_and(|s| {
            let n = s.to_lowercase();
            !e.message.to_lowercase().contains(&n)
                && !e.event.to_lowercase().contains(&n)
                && !e.component.to_lowercase().contains(&n)
                && !e.result.to_lowercase().contains(&n)
                && !e
                    .context
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&n)
        }) {
            continue;
        }
        rows.push((k.value(), e));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    rows.truncate(limit.clamp(1, 200));
    Ok(rows.into_iter().map(|(_, e)| e).collect())
}
