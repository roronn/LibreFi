use crate::utils::customer_identity::CUSTOMER_DEVICE_KEYS_TABLE;
use crate::utils::db::{
    ACCESS_POINTS_TABLE, ADMIN_AUTH_TABLE, ADMIN_SESSIONS_TABLE, BROWSER_TOKENS_TABLE,
    CONFIG_TABLE, CUSTOMER_BROWSER_DEVICE_KEYS_TABLE, CUSTOMERS_TABLE, DEVICE_SESSIONS_TABLE,
    RATES_TABLE, SALES_TABLE, SESSIONS_TABLE, SYSTEM_LOGS_TABLE, SYSTEM_TELEMETRY_TABLE,
    USERS_TABLE, VENDO_COIN_CONFIG_TABLE, VENDO_CREDENTIALS_TABLE, VENDO_PAYMENT_DEDUP_TABLE,
    VENDO_RESERVATIONS_TABLE, VENDO_SALES_ARCHIVE_TABLE, VENDO_SEQUENCES_TABLE,
    VENDO_TRANSACTIONS_TABLE, VENDOS_TABLE, VOUCHERS_TABLE, get_db,
};
use redb::{Database, ReadOnlyDatabase, ReadableDatabase, ReadableTable};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    thread,
    time::Duration,
};

const ENABLED_KEY: &str = "usb_backup_enabled";
const LAST_DAY_KEY_PREFIX: &str = "usb_backup_last_day_";
const LAST_FAILED_DAY_KEY_PREFIX: &str = "usb_backup_last_failed_day_";
const MAX_BACKUP_ATTEMPTS: u8 = 12;
const RETRY_DELAYS_SECONDS: [u64; 12] = [10, 10, 30, 30, 60, 60, 300, 300, 300, 300, 300, 300];
#[derive(Clone)]
pub struct BackupStatus {
    pub active: bool,
    pub attempts: u8,
    pub failed: bool,
    pub message: String,
}
static BACKUP_STATUS: Mutex<BackupStatus> = Mutex::new(BackupStatus {
    active: false,
    attempts: 0,
    failed: false,
    message: String::new(),
});
fn update_status(active: bool, attempts: u8, failed: bool, message: String) {
    if let Ok(mut status) = BACKUP_STATUS.lock() {
        *status = BackupStatus {
            active,
            attempts,
            failed,
            message,
        };
    }
}
pub fn status() -> BackupStatus {
    BACKUP_STATUS
        .lock()
        .map(|s| s.clone())
        .unwrap_or(BackupStatus {
            active: false,
            attempts: 0,
            failed: true,
            message: "USB backup status is unavailable".to_string(),
        })
}
fn last_failed_day_key(uuid: &str) -> String {
    format!("{LAST_FAILED_DAY_KEY_PREFIX}{uuid}")
}

fn last_day_key(uuid: &str) -> String {
    format!("{LAST_DAY_KEY_PREFIX}{uuid}")
}
const RETENTION_SECONDS: u64 = 7 * 24 * 60 * 60;
const PH_OFFSET_SECONDS: u64 = 8 * 60 * 60;
static BACKUP_LOCK: Mutex<()> = Mutex::new(());

fn now() -> u64 {
    crate::utils::db::current_timestamp()
}

fn config_value(key: &str) -> Option<String> {
    let txn = get_db().begin_read().ok()?;
    let table = txn.open_table(CONFIG_TABLE).ok()?;
    table.get(key).ok().flatten().map(|v| v.value().to_string())
}

fn set_config(key: &str, value: &str) -> Result<(), String> {
    let txn = get_db().begin_write().map_err(|e| e.to_string())?;
    {
        let mut table = txn.open_table(CONFIG_TABLE).map_err(|e| e.to_string())?;
        table.insert(key, value).map_err(|e| e.to_string())?;
    }
    txn.commit().map_err(|e| e.to_string())
}

pub fn enabled() -> bool {
    config_value(ENABLED_KEY).as_deref() == Some("true")
}
pub fn set_enabled(value: bool) -> Result<(), String> {
    set_config(ENABLED_KEY, if value { "true" } else { "false" })
}
fn ph_day(timestamp: u64) -> u64 {
    timestamp.saturating_add(PH_OFFSET_SECONDS) / 86_400
}

#[cfg(target_os = "linux")]
fn usb_partitions() -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/block") else {
        return found;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let sys_path = entry.path();
        if !sys_path.join("partition").exists() {
            continue;
        }
        let Ok(device_path) = fs::canonicalize(sys_path.join("device")) else {
            continue;
        };
        if !device_path.to_string_lossy().contains("/usb") {
            continue;
        }
        let dev = PathBuf::from("/dev").join(&name);
        let Ok(real_dev) = fs::canonicalize(&dev) else {
            continue;
        };
        let Ok(uuids) = fs::read_dir("/dev/disk/by-uuid") else {
            continue;
        };
        for uuid_entry in uuids.flatten() {
            let uuid = uuid_entry.file_name().to_string_lossy().to_string();
            if fs::canonicalize(uuid_entry.path()).ok().as_ref() == Some(&real_dev) {
                found.push((uuid, dev.clone()));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}
#[cfg(not(target_os = "linux"))]
fn usb_partitions() -> Vec<(String, PathBuf)> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn mounted_path(device: &Path) -> Option<PathBuf> {
    let wanted = fs::canonicalize(device).ok()?;
    let mounts = fs::read_to_string("/proc/mounts").ok()?;
    for line in mounts.lines() {
        let mut fields = line.split_whitespace();
        let source = fields.next()?;
        let target = fields.next()?;
        if fs::canonicalize(source).ok().as_ref() == Some(&wanted) {
            return Some(PathBuf::from(target.replace("\\040", " ")));
        }
    }
    None
}
#[cfg(not(target_os = "linux"))]
fn mounted_path(_device: &Path) -> Option<PathBuf> {
    None
}

fn usb_backup_directory() -> Result<(PathBuf, String), String> {
    #[cfg(not(target_os = "linux"))]
    {
        return Err("USB backup is supported on the Linux/OpenWrt installation only".to_string());
    }
    #[cfg(target_os = "linux")]
    {
        let devices = usb_partitions();
        let Some((uuid, device)) = devices.first() else {
            return Err("Connect a USB storage device with a supported filesystem".to_string());
        };
        let mount_path = if let Some(existing) = mounted_path(device) {
            existing
        } else {
            let mount_point = PathBuf::from("/mnt/librefi-usb").join(uuid);
            fs::create_dir_all(&mount_point)
                .map_err(|e| format!("Cannot create USB mount point: {e}"))?;
            let output = Command::new("mount")
                .args(["-o", "noatime,nodev,nosuid"])
                .arg(device)
                .arg(&mount_point)
                .output()
                .map_err(|e| format!("Unable to run mount: {e}"))?;
            if !output.status.success() {
                return Err(format!(
                    "Unable to mount USB storage: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
            mount_point
        };
        let directory = mount_path.join("librefi-backups");
        fs::create_dir_all(&directory)
            .map_err(|e| format!("Cannot create backup folder on USB: {e}"))?;
        Ok((directory, uuid.clone()))
    }
}

macro_rules! copy_table {
    ($source:expr, $destination:expr, $definition:expr) => {{
        let source_table = $source.open_table($definition).map_err(|e| e.to_string())?;
        let mut destination_table = $destination
            .open_table($definition)
            .map_err(|e| e.to_string())?;
        for item in source_table.iter().map_err(|e| e.to_string())? {
            let (key, value) = item.map_err(|e| e.to_string())?;
            destination_table
                .insert(key.value(), value.value())
                .map_err(|e| e.to_string())?;
        }
    }};
}
macro_rules! replace_table {
    ($source:expr, $destination:expr, $definition:expr) => {{
        let source_table = $source.open_table($definition).map_err(|e| e.to_string())?;
        let mut destination_table = $destination
            .open_table($definition)
            .map_err(|e| e.to_string())?;
        destination_table
            .retain(|_, _| false)
            .map_err(|e| e.to_string())?;
        for item in source_table.iter().map_err(|e| e.to_string())? {
            let (key, value) = item.map_err(|e| e.to_string())?;
            destination_table
                .insert(key.value(), value.value())
                .map_err(|e| e.to_string())?;
        }
    }};
}
fn copy_all_tables(
    source: &redb::ReadTransaction,
    destination: &redb::WriteTransaction,
) -> Result<(), String> {
    copy_table!(source, destination, USERS_TABLE);
    copy_table!(source, destination, RATES_TABLE);
    copy_table!(source, destination, VOUCHERS_TABLE);
    copy_table!(source, destination, CONFIG_TABLE);
    copy_table!(source, destination, ADMIN_AUTH_TABLE);
    copy_table!(source, destination, ADMIN_SESSIONS_TABLE);
    copy_table!(source, destination, SALES_TABLE);
    copy_table!(source, destination, SESSIONS_TABLE);
    copy_table!(source, destination, DEVICE_SESSIONS_TABLE);
    copy_table!(source, destination, BROWSER_TOKENS_TABLE);
    copy_table!(source, destination, CUSTOMER_DEVICE_KEYS_TABLE);
    copy_table!(source, destination, CUSTOMER_BROWSER_DEVICE_KEYS_TABLE);
    copy_table!(source, destination, CUSTOMERS_TABLE);
    copy_table!(source, destination, VENDOS_TABLE);
    copy_table!(source, destination, ACCESS_POINTS_TABLE);
    copy_table!(source, destination, VENDO_CREDENTIALS_TABLE);
    copy_table!(source, destination, VENDO_TRANSACTIONS_TABLE);
    copy_table!(source, destination, VENDO_PAYMENT_DEDUP_TABLE);
    copy_table!(source, destination, VENDO_SALES_ARCHIVE_TABLE);
    copy_table!(source, destination, VENDO_SEQUENCES_TABLE);
    copy_table!(source, destination, VENDO_RESERVATIONS_TABLE);
    copy_table!(source, destination, VENDO_COIN_CONFIG_TABLE);
    copy_table!(source, destination, SYSTEM_TELEMETRY_TABLE);
    copy_table!(source, destination, SYSTEM_LOGS_TABLE);
    Ok(())
}

fn create_backup_with_retention(prune: bool) -> Result<String, String> {
    if !enabled() {
        return Err("USB backup is disabled in Admin Settings".to_string());
    }
    let _guard = BACKUP_LOCK
        .lock()
        .map_err(|_| "Backup lock is unavailable".to_string())?;
    let (directory, uuid) = usb_backup_directory()?;
    let timestamp = now();
    let filename = format!("librefi-{timestamp}.redb");
    let final_path = directory.join(&filename);
    let temp_path = directory.join(format!(".{filename}.incomplete"));
    if final_path.exists() || temp_path.exists() {
        return Err("A backup with this timestamp already exists; retry shortly".to_string());
    }
    let source_snapshot = get_db().begin_read().map_err(|e| e.to_string())?;
    let destination_db = match Database::create(&temp_path) {
        Ok(db) => db,
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            return Err(error.to_string());
        }
    };
    let write_txn = match destination_db.begin_write() {
        Ok(txn) => txn,
        Err(error) => {
            drop(destination_db);
            let _ = fs::remove_file(&temp_path);
            return Err(error.to_string());
        }
    };
    if let Err(error) = copy_all_tables(&source_snapshot, &write_txn) {
        drop(write_txn);
        drop(destination_db);
        let _ = fs::remove_file(&temp_path);
        return Err(format!("Backup snapshot failed: {error}"));
    }
    if let Err(error) = write_txn.commit() {
        drop(destination_db);
        let _ = fs::remove_file(&temp_path);
        return Err(error.to_string());
    }
    drop(source_snapshot);
    drop(destination_db);
    let validation = (|| -> Result<(), String> {
        let db = ReadOnlyDatabase::open(&temp_path).map_err(|e| e.to_string())?;
        let txn = db.begin_read().map_err(|e| e.to_string())?;
        macro_rules! check {
            ($definition:expr) => {{
                let table = txn.open_table($definition).map_err(|e| e.to_string())?;
                for item in table.iter().map_err(|e| e.to_string())? {
                    let _ = item.map_err(|e| e.to_string())?;
                }
            }};
        }
        check!(USERS_TABLE);
        check!(RATES_TABLE);
        check!(VOUCHERS_TABLE);
        check!(CONFIG_TABLE);
        check!(ADMIN_AUTH_TABLE);
        check!(ADMIN_SESSIONS_TABLE);
        check!(SALES_TABLE);
        check!(SESSIONS_TABLE);
        check!(DEVICE_SESSIONS_TABLE);
        check!(BROWSER_TOKENS_TABLE);
        check!(CUSTOMER_DEVICE_KEYS_TABLE);
        check!(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE);
        check!(CUSTOMERS_TABLE);
        check!(VENDOS_TABLE);
        check!(ACCESS_POINTS_TABLE);
        check!(VENDO_CREDENTIALS_TABLE);
        check!(VENDO_TRANSACTIONS_TABLE);
        check!(VENDO_PAYMENT_DEDUP_TABLE);
        check!(VENDO_SALES_ARCHIVE_TABLE);
        check!(VENDO_SEQUENCES_TABLE);
        check!(VENDO_RESERVATIONS_TABLE);
        check!(VENDO_COIN_CONFIG_TABLE);
        Ok(())
    })();
    if let Err(error) = validation {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("Backup validation failed: {error}"));
    }
    fs::rename(&temp_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&temp_path);
        format!("Unable to publish completed backup: {e}")
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&final_path, fs::Permissions::from_mode(0o600));
    }
    if prune {
        prune_old_backups(&directory)?;
    }
    set_config(&last_day_key(&uuid), &ph_day(timestamp).to_string())?;
    Ok(filename)
}

pub fn create_backup() -> Result<String, String> {
    create_backup_with_retention(true)
}

fn prune_old_backups(directory: &Path) -> Result<(), String> {
    let cutoff = now().saturating_sub(RETENTION_SECONDS);
    for entry in fs::read_dir(directory).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("librefi-") || !name.ends_with(".redb") {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        if modified.is_some_and(|value| value < cutoff) {
            fs::remove_file(entry.path())
                .map_err(|e| format!("Unable to remove expired LibreFi backup {name}: {e}"))?;
        }
    }
    Ok(())
}

pub fn list_backups() -> Result<Vec<String>, String> {
    let (directory, _uuid) = usb_backup_directory()?;
    let mut backups = Vec::new();
    for entry in fs::read_dir(directory).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("librefi-")
            && name.ends_with(".redb")
            && entry.file_type().map(|t| t.is_file()).unwrap_or(false)
        {
            backups.push(name);
        }
    }
    backups.sort();
    backups.reverse();
    Ok(backups)
}

pub fn restore_backup(filename: &str) -> Result<(), String> {
    if !enabled() {
        return Err("USB backup is disabled in Admin Settings".to_string());
    }
    if filename.contains('/')
        || filename.contains('\\')
        || !filename.starts_with("librefi-")
        || !filename.ends_with(".redb")
    {
        return Err("Invalid backup filename".to_string());
    }
    // Preserve the selected source file until the restore transaction has committed.
    create_backup_with_retention(false)?;
    let (directory, uuid) = usb_backup_directory()?;
    let source_path = directory.join(filename);
    if !source_path.is_file() {
        return Err("Selected backup was not found on the connected USB drive".to_string());
    }
    let source_db = ReadOnlyDatabase::open(&source_path)
        .map_err(|e| format!("Backup cannot be opened: {e}"))?;
    let source_txn = source_db.begin_read().map_err(|e| e.to_string())?;
    macro_rules! validate {
        ($definition:expr) => {{
            let table = source_txn
                .open_table($definition)
                .map_err(|e| format!("Backup is incompatible: {e}"))?;
            for item in table.iter().map_err(|e| e.to_string())? {
                let _ = item.map_err(|e| e.to_string())?;
            }
        }};
    }
    validate!(USERS_TABLE);
    validate!(RATES_TABLE);
    validate!(VOUCHERS_TABLE);
    validate!(CONFIG_TABLE);
    validate!(ADMIN_AUTH_TABLE);
    validate!(ADMIN_SESSIONS_TABLE);
    validate!(SALES_TABLE);
    validate!(SESSIONS_TABLE);
    validate!(DEVICE_SESSIONS_TABLE);
    validate!(BROWSER_TOKENS_TABLE);
    validate!(CUSTOMER_DEVICE_KEYS_TABLE);
    validate!(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE);
    validate!(CUSTOMERS_TABLE);
    validate!(VENDOS_TABLE);
    validate!(ACCESS_POINTS_TABLE);
    validate!(VENDO_CREDENTIALS_TABLE);
    validate!(VENDO_TRANSACTIONS_TABLE);
    validate!(VENDO_PAYMENT_DEDUP_TABLE);
    validate!(VENDO_SALES_ARCHIVE_TABLE);
    validate!(VENDO_SEQUENCES_TABLE);
    validate!(VENDO_RESERVATIONS_TABLE);
    validate!(VENDO_COIN_CONFIG_TABLE);

    let write_txn = get_db().begin_write().map_err(|e| e.to_string())?;
    let result = (|| -> Result<(), String> {
        replace_table!(source_txn, write_txn, USERS_TABLE);
        replace_table!(source_txn, write_txn, RATES_TABLE);
        replace_table!(source_txn, write_txn, VOUCHERS_TABLE);
        replace_table!(source_txn, write_txn, CONFIG_TABLE);
        replace_table!(source_txn, write_txn, ADMIN_AUTH_TABLE);
        replace_table!(source_txn, write_txn, ADMIN_SESSIONS_TABLE);
        replace_table!(source_txn, write_txn, SALES_TABLE);
        replace_table!(source_txn, write_txn, SESSIONS_TABLE);
        replace_table!(source_txn, write_txn, DEVICE_SESSIONS_TABLE);
        replace_table!(source_txn, write_txn, BROWSER_TOKENS_TABLE);
        replace_table!(source_txn, write_txn, CUSTOMER_DEVICE_KEYS_TABLE);
        replace_table!(source_txn, write_txn, CUSTOMER_BROWSER_DEVICE_KEYS_TABLE);
        replace_table!(source_txn, write_txn, CUSTOMERS_TABLE);
        replace_table!(source_txn, write_txn, VENDOS_TABLE);
        replace_table!(source_txn, write_txn, ACCESS_POINTS_TABLE);
        replace_table!(source_txn, write_txn, VENDO_CREDENTIALS_TABLE);
        replace_table!(source_txn, write_txn, VENDO_TRANSACTIONS_TABLE);
        replace_table!(source_txn, write_txn, VENDO_PAYMENT_DEDUP_TABLE);
        replace_table!(source_txn, write_txn, VENDO_SALES_ARCHIVE_TABLE);
        replace_table!(source_txn, write_txn, VENDO_SEQUENCES_TABLE);
        replace_table!(source_txn, write_txn, VENDO_RESERVATIONS_TABLE);
        replace_table!(source_txn, write_txn, VENDO_COIN_CONFIG_TABLE);
        Ok(())
    })();
    if let Err(error) = result {
        drop(write_txn);
        return Err(format!(
            "Restore was not committed; the live database remains unchanged: {error}"
        ));
    }
    write_txn
        .commit()
        .map_err(|e| format!("Restore transaction was not committed: {e}"))?;
    set_config(ENABLED_KEY, "true")?;
    set_config(&last_day_key(&uuid), &ph_day(now()).to_string())?;
    prune_old_backups(&directory)?;
    Ok(())
}

fn run_backup_operation(uuid: String, scheduled_day: Option<u64>) {
    thread::spawn(move || {
        for attempt in 1..=MAX_BACKUP_ATTEMPTS {
            if !enabled() {
                update_status(
                    false,
                    attempt - 1,
                    false,
                    "USB backup was disabled; retry cycle stopped".to_string(),
                );
                return;
            }
            while enabled()
                && !usb_partitions()
                    .iter()
                    .any(|(found_uuid, _)| found_uuid == &uuid)
            {
                update_status(true, attempt - 1, false, "USB disconnected. Waiting for the same USB drive to reconnect; attempt count is paused.".to_string());
                thread::sleep(Duration::from_secs(10));
            }
            if !enabled() {
                update_status(
                    false,
                    attempt - 1,
                    false,
                    "USB backup was disabled; retry cycle stopped".to_string(),
                );
                return;
            }
            update_status(
                true,
                attempt,
                false,
                format!(
                    "Creating and validating backup (attempt {attempt} of {MAX_BACKUP_ATTEMPTS})"
                ),
            );
            match create_backup() {
                Ok(filename) => {
                    crate::utils::system_logs::log_event(
                        "Info",
                        "USB backups",
                        "Backup completed",
                        "usb_backup",
                        "Success",
                        "USB database backup completed and validated",
                        Some(&filename),
                    );
                    update_status(false, 0, false, format!("Backup successful: {filename}"));
                    println!("USB backup completed: {filename}");
                    return;
                }
                Err(error) => {
                    let permanent = error.to_ascii_lowercase().contains("no space left")
                        || error.to_ascii_lowercase().contains("enospc");
                    if permanent {
                        crate::utils::system_logs::log_event(
                            "Error",
                            "USB backups",
                            "Insufficient storage",
                            "usb_backup",
                            "Failed",
                            "USB backup stopped because storage is full; previous backups were preserved",
                            None,
                        );
                        update_status(
                            false,
                            attempt,
                            true,
                            format!(
                                "Backup stopped: USB storage is full. Free space and start a new backup. Details: {error}"
                            ),
                        );
                        if let Some(day) = scheduled_day {
                            let _ = set_config(&last_failed_day_key(&uuid), &day.to_string());
                        }
                        return;
                    }
                    if attempt == MAX_BACKUP_ATTEMPTS {
                        crate::utils::system_logs::log_event(
                            "Critical",
                            "USB backups",
                            "Maximum retry limit reached",
                            "usb_backup",
                            "Failed",
                            "USB backup failed after the maximum attempts; previous valid backups were preserved",
                            None,
                        );
                        update_status(
                            false,
                            attempt,
                            true,
                            format!(
                                "Backup failed after {MAX_BACKUP_ATTEMPTS} consecutive attempts. Previous valid backups were kept. Last error: {error}"
                            ),
                        );
                        if let Some(day) = scheduled_day {
                            let _ = set_config(&last_failed_day_key(&uuid), &day.to_string());
                        }
                        eprintln!(
                            "USB backup failed after {MAX_BACKUP_ATTEMPTS} attempts: {error}"
                        );
                        return;
                    }
                    let delay = RETRY_DELAYS_SECONDS[(attempt - 1) as usize];
                    crate::utils::system_logs::log_event(
                        "Warning",
                        "USB backups",
                        "Backup retry scheduled",
                        "usb_backup",
                        "Retrying",
                        "USB backup attempt failed; a retry was scheduled",
                        Some(&format!("attempt={attempt}; delay_seconds={delay}")),
                    );
                    update_status(
                        true,
                        attempt,
                        false,
                        format!(
                            "Backup attempt {attempt} failed: {error}. Retrying after {delay} seconds."
                        ),
                    );
                    // Check the enable switch periodically so OFF stops retries promptly.
                    for _ in 0..delay {
                        if !enabled() {
                            update_status(
                                false,
                                attempt,
                                false,
                                "USB backup was disabled; retry cycle stopped".to_string(),
                            );
                            return;
                        }
                        thread::sleep(Duration::from_secs(1));
                    }
                }
            }
        }
    });
}

pub fn start_manual_backup() -> Result<(), String> {
    if !enabled() {
        return Err("USB backup is disabled in Admin Settings".to_string());
    }
    let uuid = usb_partitions()
        .first()
        .map(|(uuid, _)| uuid.clone())
        .ok_or_else(|| "Connect the USB drive before starting a manual backup".to_string())?;
    if status().active {
        return Err("A USB backup operation is already running".to_string());
    }
    update_status(true, 0, false, "Manual backup started".to_string());
    run_backup_operation(uuid, None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::copy_all_tables;
    use crate::utils::customer_identity::CUSTOMER_DEVICE_KEYS_TABLE;
    use crate::utils::db::{
        CUSTOMER_BROWSER_DEVICE_KEYS_TABLE, generate_secure_id, get_db, init_test_db_once,
    };
    use redb::{Database, ReadableDatabase, ReadableTable};

    #[test]
    fn backup_copies_both_customer_device_identity_tables() {
        init_test_db_once();
        let device_key = format!("device-key-{}", generate_secure_id().unwrap());
        let browser_key = format!("browser-key-{}", generate_secure_id().unwrap());

        {
            let txn = get_db().begin_write().unwrap();
            txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE)
                .unwrap()
                .insert(device_key.as_str(), "registered-device-record")
                .unwrap();
            txn.open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
                .unwrap()
                .insert(browser_key.as_str(), "browser-device-association")
                .unwrap();
            txn.commit().unwrap();
        }

        let path = std::env::temp_dir().join(format!(
            "librefi-identity-backup-{}.redb",
            generate_secure_id().unwrap()
        ));
        let backup = Database::create(&path).unwrap();
        let source = get_db().begin_read().unwrap();
        let destination = backup.begin_write().unwrap();
        copy_all_tables(&source, &destination).unwrap();
        destination.commit().unwrap();
        drop(source);
        drop(backup);

        let restored = Database::open(&path).unwrap();
        let txn = restored.begin_read().unwrap();
        let device_keys = txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE).unwrap();
        assert_eq!(
            device_keys
                .get(device_key.as_str())
                .unwrap()
                .unwrap()
                .value(),
            "registered-device-record"
        );
        let browser_keys = txn.open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE).unwrap();
        assert_eq!(
            browser_keys
                .get(browser_key.as_str())
                .unwrap()
                .unwrap()
                .value(),
            "browser-device-association"
        );
        drop(browser_keys);
        drop(device_keys);
        drop(txn);
        drop(restored);
        let _ = std::fs::remove_file(path);
    }
}

pub fn start_scheduler() {
    thread::spawn(|| {
        loop {
            thread::sleep(Duration::from_secs(10));
            if !enabled() || status().active {
                continue;
            }
            let today = ph_day(now());
            let Some((uuid, _)) = usb_partitions().first().cloned() else {
                continue;
            };
            let last_day = config_value(&last_day_key(&uuid)).and_then(|v| v.parse::<u64>().ok());
            let failed_day =
                config_value(&last_failed_day_key(&uuid)).and_then(|v| v.parse::<u64>().ok());
            if last_day.is_some_and(|day| day >= today)
                || failed_day.is_some_and(|day| day >= today)
            {
                continue;
            }
            update_status(true, 0, false, "Daily USB backup started".to_string());
            run_backup_operation(uuid, Some(today));
        }
    });
}
