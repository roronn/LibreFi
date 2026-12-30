use crate::utils::vendo_network::VENDO_SUBNET_OCTETS;
use rand::RngCore;
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub const WIFI_GRACE_SECONDS: u64 = 7 * 60;

pub fn disconnect_grace_elapsed(disconnected_at: u64, now: u64, grace_seconds: u64) -> bool {
    now >= disconnected_at.saturating_add(grace_seconds)
}

pub fn session_recovery_grace_elapsed(session: &Session, now: u64) -> bool {
    session.disconnected_at.is_some_and(|disconnected_at| {
        disconnect_grace_elapsed(disconnected_at, now, configured_wifi_grace_seconds())
    })
}

pub fn configured_wifi_grace_seconds() -> u64 {
    let Some(db) = DB.get() else {
        return WIFI_GRACE_SECONDS;
    };
    let Ok(txn) = db.begin_read() else {
        return WIFI_GRACE_SECONDS;
    };
    let Ok(table) = txn.open_table(CONFIG_TABLE) else {
        return WIFI_GRACE_SECONDS;
    };
    table
        .get("wifi_grace_seconds")
        .ok()
        .flatten()
        .and_then(|value| value.value().parse::<u64>().ok())
        .filter(|seconds| (420..=3600).contains(seconds))
        .unwrap_or(WIFI_GRACE_SECONDS)
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct SessionCredit {
    pub remaining_seconds: u64,
    pub credited_at: u64,
    #[serde(default)]
    pub expires_at: Option<u64>,
}

fn credit_validity_expiry(seconds: u64, credited_at: u64, enabled: bool) -> Option<u64> {
    if !enabled || seconds == 0 {
        return None;
    }
    let multiplier_tenths = credit_validity_multiplier_tenths();
    let scaled = (seconds as u128 * multiplier_tenths as u128 + 9) / 10;
    let validity_seconds = (scaled.min(u64::MAX as u128) as u64).max(86_400);
    Some(credited_at.saturating_add(validity_seconds))
}

pub fn credit_validity_enabled() -> bool {
    let Some(db) = DB.get() else {
        return false;
    };
    let Ok(txn) = db.begin_read() else {
        return false;
    };
    let Ok(table) = txn.open_table(CONFIG_TABLE) else {
        return false;
    };
    table
        .get("credit_validity_enabled")
        .ok()
        .flatten()
        .map(|value| value.value() == "true")
        .unwrap_or(false)
}

pub fn credit_validity_multiplier_tenths() -> u64 {
    let Some(db) = DB.get() else {
        return 15;
    };
    let Ok(txn) = db.begin_read() else {
        return 15;
    };
    let Ok(table) = txn.open_table(CONFIG_TABLE) else {
        return 15;
    };
    table
        .get("credit_validity_multiplier_tenths")
        .ok()
        .flatten()
        .and_then(|value| value.value().parse::<u64>().ok())
        .filter(|tenths| *tenths >= 15)
        .unwrap_or(15)
}

pub fn set_credit_validity_multiplier_tenths(multiplier_tenths: u64) -> Result<(), String> {
    if multiplier_tenths < 15 {
        return Err("Credit validity multiplier cannot be lower than 1.5x".to_string());
    }
    let txn = get_db().begin_write().map_err(|error| error.to_string())?;
    {
        let mut config = txn
            .open_table(CONFIG_TABLE)
            .map_err(|error| error.to_string())?;
        config
            .insert(
                "credit_validity_multiplier_tenths",
                multiplier_tenths.to_string().as_str(),
            )
            .map_err(|error| error.to_string())?;
    }
    txn.commit().map_err(|error| error.to_string())
}

pub fn set_credit_validity_enabled(enabled: bool) -> Result<(), String> {
    let write_txn = get_db().begin_write().map_err(|error| error.to_string())?;
    if !enabled {
        let updates = {
            let sessions = write_txn
                .open_table(SESSIONS_TABLE)
                .map_err(|error| error.to_string())?;
            sessions
                .iter()
                .map_err(|error| error.to_string())?
                .map(|entry| {
                    let (key, value) = entry.map_err(|error| error.to_string())?;
                    let mut session: Session =
                        serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
                    // Settle while validity is still enabled so disabling cannot
                    // resurrect credits whose deadlines have already passed.
                    session.settle(current_timestamp());
                    for credit in &mut session.credits {
                        credit.expires_at = None;
                    }
                    let json =
                        serde_json::to_string(&session).map_err(|error| error.to_string())?;
                    Ok::<_, String>((key.value().to_string(), json))
                })
                .collect::<Result<Vec<_>, String>>()?
        };
        let mut sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        for (id, json) in updates {
            sessions
                .insert(id.as_str(), json.as_str())
                .map_err(|error| error.to_string())?;
        }
    }
    {
        let mut config = write_txn
            .open_table(CONFIG_TABLE)
            .map_err(|error| error.to_string())?;
        config
            .insert(
                "credit_validity_enabled",
                if enabled { "true" } else { "false" },
            )
            .map_err(|error| error.to_string())?;
    }
    write_txn.commit().map_err(|error| error.to_string())
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct User {
    pub name: String,
    pub ip: String,
    pub paused: bool,
    pub pause_attempts: u8,
    pub pause_day: u32,
    pub paused_on: u32,
    pub expires_on: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Session {
    pub name: String,
    pub ip: String,
    pub remaining_seconds: u64,
    pub last_accounted_at: u64,
    #[serde(default)]
    pub last_activity_at: u64,
    pub paused: bool,
    pub pause_attempts: u8,
    pub pause_day: u32,
    pub wifi_connected: bool,
    pub disconnected_at: Option<u64>,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(default)]
    pub expired_at: Option<u64>,
    #[serde(default)]
    pub recovery_voucher_code: Option<String>,
    #[serde(default)]
    pub session_voucher_reference: Option<String>,
    #[serde(default)]
    pub credits: Vec<SessionCredit>,
}

impl Session {
    pub fn new(name: String, ip: String, now: u64) -> Self {
        Self {
            name,
            ip,
            remaining_seconds: 0,
            last_accounted_at: now,
            last_activity_at: now,
            paused: false,
            pause_attempts: 0,
            pause_day: (now / 86400) as u32,
            wifi_connected: true,
            disconnected_at: None,
            customer_id: None,
            expired_at: None,
            recovery_voucher_code: None,
            session_voucher_reference: None,
            credits: Vec::new(),
        }
    }

    pub fn add_credit(&mut self, seconds: u64, now: u64, validity_enabled: bool) {
        if seconds == 0 {
            return;
        }
        self.last_activity_at = now;
        // Account for time elapsed on existing credits before adding this one.
        // Otherwise resetting last_accounted_at below can give the session free time.
        self.settle(now);
        // Grandfather pre-feature balances rather than starting their validity clock now.
        if self.credits.is_empty() && self.remaining_seconds > 0 {
            self.credits.push(SessionCredit {
                remaining_seconds: self.remaining_seconds,
                credited_at: now,
                expires_at: None,
            });
        }
        self.credits.push(SessionCredit {
            remaining_seconds: seconds,
            credited_at: now,
            expires_at: credit_validity_expiry(seconds, now, validity_enabled),
        });
        self.credits
            .sort_by_key(|credit| (credit.expires_at.unwrap_or(u64::MAX), credit.credited_at));
        self.remaining_seconds = self.credits.iter().fold(0u64, |sum, credit| {
            sum.saturating_add(credit.remaining_seconds)
        });
        self.expired_at = None;
        self.last_accounted_at = now;
    }

    pub fn settle(&mut self, now: u64) {
        if self.credits.is_empty() {
            if self.paused || self.remaining_seconds == 0 {
                self.last_accounted_at = self.last_accounted_at.max(now);
                return;
            }
            let charge_until = if self.wifi_connected {
                now
            } else if let Some(disconnected_at) = self.disconnected_at {
                now.min(disconnected_at.saturating_add(configured_wifi_grace_seconds()))
            } else {
                self.last_accounted_at
            };
            let elapsed = charge_until.saturating_sub(self.last_accounted_at);
            let previous_remaining = self.remaining_seconds;
            if elapsed >= previous_remaining {
                self.expired_at = Some(self.last_accounted_at.saturating_add(previous_remaining));
            }
            self.remaining_seconds = previous_remaining.saturating_sub(elapsed);
            self.last_accounted_at = self.last_accounted_at.max(charge_until);
            return;
        }

        let before_expiry = self.remaining_seconds;
        self.credits
            .retain(|credit| credit.expires_at.map_or(true, |deadline| deadline > now));
        let available = self.credits.iter().fold(0u64, |sum, credit| {
            sum.saturating_add(credit.remaining_seconds)
        });
        if available == 0 {
            self.remaining_seconds = 0;
            if before_expiry > 0 {
                self.expired_at = Some(now);
            }
            self.last_accounted_at = self.last_accounted_at.max(now);
            return;
        }
        if self.paused {
            self.remaining_seconds = available;
            self.last_accounted_at = self.last_accounted_at.max(now);
            return;
        }

        let charge_until = if self.wifi_connected {
            now
        } else if let Some(disconnected_at) = self.disconnected_at {
            now.min(disconnected_at.saturating_add(configured_wifi_grace_seconds()))
        } else {
            self.last_accounted_at
        };
        let elapsed = charge_until.saturating_sub(self.last_accounted_at);
        let prior_balance = available;
        let mut to_consume = elapsed;
        for credit in &mut self.credits {
            if to_consume == 0 {
                break;
            }
            let consumed = credit.remaining_seconds.min(to_consume);
            credit.remaining_seconds -= consumed;
            to_consume -= consumed;
        }
        self.credits.retain(|credit| credit.remaining_seconds > 0);
        self.remaining_seconds = self.credits.iter().fold(0u64, |sum, credit| {
            sum.saturating_add(credit.remaining_seconds)
        });
        if self.remaining_seconds == 0 && elapsed > 0 {
            self.expired_at = Some(self.last_accounted_at.saturating_add(prior_balance));
        }
        self.last_accounted_at = self.last_accounted_at.max(charge_until);
    }

    pub fn set_wifi_connected(&mut self, connected: bool, now: u64) {
        self.settle(now);

        if connected {
            self.last_activity_at = now;
            self.wifi_connected = true;
            self.disconnected_at = None;
            self.last_accounted_at = now;
        } else if self.wifi_connected {
            self.wifi_connected = false;
            self.disconnected_at = Some(now);
            self.last_accounted_at = now;
        }
    }

    pub fn set_paused(&mut self, paused: bool, now: u64) {
        self.settle(now);
        self.last_activity_at = now;
        self.paused = paused;
        self.last_accounted_at = now;
    }

    pub fn status(&self, _now: u64) -> &'static str {
        if self.remaining_seconds == 0 {
            return "expired";
        }

        if self.paused {
            return "paused";
        }

        if !self.wifi_connected {
            return "disconnected";
        }

        "connected"
    }

    pub fn remaining_at(&self, now: u64) -> u64 {
        let mut copy = self.clone();
        copy.settle(now);
        copy.remaining_seconds
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Customer {
    pub customer_id: String,
    pub created_at: u64,
    pub active_session_id: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Vendo {
    pub vendo_id: String,
    pub name: String,
    pub enabled: bool,
    pub created_at: u64,
    #[serde(default)]
    pub physical_mac: Option<String>,
    #[serde(default)]
    pub static_ip: Option<String>,
}
fn default_coin_value_per_pulse() -> u32 {
    1
}
fn default_pulse_debounce_ms() -> u32 {
    50
}
fn default_pulse_batch_delay_ms() -> u32 {
    200
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct VendoCoinSettings {
    #[serde(default = "default_coin_value_per_pulse")]
    pub coin_value_per_pulse: u32,
    #[serde(default = "default_pulse_debounce_ms")]
    pub pulse_debounce_ms: u32,
    #[serde(default = "default_pulse_batch_delay_ms")]
    pub pulse_batch_delay_ms: u32,
}

impl Default for VendoCoinSettings {
    fn default() -> Self {
        Self {
            coin_value_per_pulse: 1,
            pulse_debounce_ms: 50,
            pulse_batch_delay_ms: 200,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct VendoReservation {
    pub vendo_id: String,
    pub session_id: String,
    pub mac: String,
    pub reserved_at: u64,
    #[serde(default)]
    pub closing: bool,
    #[serde(default = "default_coin_value_per_pulse")]
    pub coin_value_per_pulse: u32,
    #[serde(default = "default_pulse_debounce_ms")]
    pub pulse_debounce_ms: u32,
    #[serde(default = "default_pulse_batch_delay_ms")]
    pub pulse_batch_delay_ms: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct VendoCredential {
    pub vendo_id: String,
    pub credential_hash: String,
    pub created_at: u64,
    pub revoked_at: Option<u64>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct VendoTransaction {
    pub vendo_id: String,
    pub event_id: String,
    pub sequence: u64,
    pub amount: u32,
    pub pulse_count: u32,
    pub device_timestamp: u64,
    pub received_at: u64,
    pub status: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct VendoSequence {
    pub vendo_id: String,
    pub sequence: u64,
    pub event_id: String,
    pub received_at: u64,
    #[serde(default)]
    pub event_fingerprint: String,
}
#[derive(Debug, Clone)]
pub struct VendoPaymentEvent {
    pub vendo_id: String,
    pub event_id: String,
    pub sequence: u64,
    pub amount: u32,
    pub pulse_count: u32,
    pub device_timestamp: u64,
}

fn vendo_payment_fingerprint(event: &VendoPaymentEvent) -> Result<String, String> {
    let payload = serde_json::to_string(&(
        event.vendo_id.as_str(),
        event.event_id.as_str(),
        event.sequence,
        event.amount,
        event.pulse_count,
        event.device_timestamp,
    ))
    .map_err(|error| error.to_string())?;

    Ok(hash_recovery_token(&payload))
}

/// Backfills the 120-day detailed-payment dedup index from retained transaction
/// records. The latest event fingerprint is also stored in VENDO_SEQUENCES_TABLE
/// so a firmware retry of the most recently accepted payment remains recognizable
/// after the financial detail and short-lived dedup row have been pruned.
pub fn backfill_vendo_payment_dedup_index() -> Result<usize, String> {
    let cutoff = current_timestamp().saturating_sub(120 * 24 * 60 * 60);
    backfill_vendo_payment_dedup_index_before(cutoff)
}

pub fn backfill_vendo_payment_dedup_index_before(cutoff: u64) -> Result<usize, String> {
    let write_txn = get_db().begin_write().map_err(|error| error.to_string())?;
    let mut entries = Vec::<(String, String)>::new();

    {
        let transactions = write_txn
            .open_table(VENDO_TRANSACTIONS_TABLE)
            .map_err(|error| error.to_string())?;

        let iter = transactions.iter().map_err(|error| error.to_string())?;
        for entry in iter {
            let (key, value) = entry.map_err(|error| error.to_string())?;
            let transaction: VendoTransaction =
                serde_json::from_str(value.value()).map_err(|error| error.to_string())?;

            let expected_key = format!(
                "{}:{}{}",
                transaction.vendo_id.len(),
                transaction.vendo_id,
                transaction.event_id
            );
            if key.value() != expected_key {
                return Err("Vendo transaction key does not match its payment event".to_string());
            }
            // Only backfill fingerprints for detailed transactions still inside
            // the 120-day retention window. Older entries are pruned with their rows.
            if transaction.received_at < cutoff {
                continue;
            }

            let event = VendoPaymentEvent {
                vendo_id: transaction.vendo_id,
                event_id: transaction.event_id,
                sequence: transaction.sequence,
                amount: transaction.amount,
                pulse_count: transaction.pulse_count,
                device_timestamp: transaction.device_timestamp,
            };
            entries.push((expected_key, vendo_payment_fingerprint(&event)?));
        }
    }

    let mut inserted = 0usize;
    {
        let mut dedup = write_txn
            .open_table(VENDO_PAYMENT_DEDUP_TABLE)
            .map_err(|error| error.to_string())?;

        for (key, fingerprint) in entries {
            // Copy the value out of redb's read guard before inserting, so the
            // immutable table borrow ends before the mutable operation.
            let existing_fingerprint = dedup
                .get(key.as_str())
                .map_err(|error| error.to_string())?
                .map(|existing| existing.value().to_string());

            match existing_fingerprint {
                Some(existing) if existing != fingerprint => {
                    return Err("Existing payment deduplication fingerprint does not match transaction history".to_string());
                }
                Some(_) => {}
                None => {
                    dedup
                        .insert(key.as_str(), fingerprint.as_str())
                        .map_err(|error| error.to_string())?;
                    inserted += 1;
                }
            }
        }
    }

    write_txn.commit().map_err(|error| error.to_string())?;
    Ok(inserted)
}

#[derive(Debug, Clone)]
pub enum VendoPaymentResult {
    Credited {
        session_id: String,
        session: Session,
        browser_token: Option<String>,
    },
    Duplicate {
        original_event_id: String,
    },
}
pub static DB: OnceLock<Database> = OnceLock::new();

pub const USERS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("users");
pub const RATES_TABLE: TableDefinition<u32, &str> = TableDefinition::new("rates");
pub const VOUCHERS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("vouchers");
pub const CONFIG_TABLE: TableDefinition<&str, &str> = TableDefinition::new("config");
pub const ADMIN_AUTH_TABLE: TableDefinition<&str, &str> = TableDefinition::new("admin_auth");
pub const ADMIN_SESSIONS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("admin_sessions");
pub const SALES_TABLE: TableDefinition<u32, u32> = TableDefinition::new("sales");

pub const SESSIONS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("sessions");
pub const DEVICE_SESSIONS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("device_sessions");
pub const BROWSER_TOKENS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("browser_tokens");
pub const CUSTOMER_BROWSER_DEVICE_KEYS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("customer_browser_device_keys");
pub const CUSTOMERS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("customers");

// Multi-vendo registry and payment tables
pub const VENDOS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("vendos");

// Registered external access points are managed as installation inventory.
pub const ACCESS_POINTS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("access_points");

pub const VENDO_CREDENTIALS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("vendo_credentials");

pub const VENDO_TRANSACTIONS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("vendo_transactions");

// Compact index of accepted payment fingerprints, retained with detailed
// transaction rows for 120 days. The latest per-vendo sequence is retained
// separately and indefinitely as the replay/ordering high-water mark.
pub const VENDO_PAYMENT_DEDUP_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("vendo_payment_dedup");

// Daily coin-sales aggregates retained after detailed transaction pruning.
pub const VENDO_SALES_ARCHIVE_TABLE: TableDefinition<u64, &str> =
    TableDefinition::new("vendo_sales_archive");

// Compact timestamp-keyed CPU, RAM, and storage history.
pub const SYSTEM_TELEMETRY_TABLE: TableDefinition<u64, &str> =
    TableDefinition::new("system_telemetry");
pub const SYSTEM_LOGS_TABLE: TableDefinition<u64, &str> = TableDefinition::new("system_logs");

pub const VENDO_SEQUENCES_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("vendo_sequences");
pub const VENDO_RESERVATIONS_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("vendo_reservations");
pub const VENDO_COIN_CONFIG_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("vendo_coin_config");

#[cfg(unix)]
fn restrict_database_file_permissions(db_path: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(db_path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_database_file_permissions(_db_path: &str) -> std::io::Result<()> {
    Ok(())
}

pub fn init_db(db_path: &str) {
    if let Some(parent) = std::path::Path::new(db_path).parent() {
        std::fs::create_dir_all(parent).expect("Failed to create database directory");
    }

    let db = Database::create(db_path).expect("Failed to create database");
    restrict_database_file_permissions(db_path)
        .expect("Failed to restrict database file permissions");

    let write_txn = db.begin_write().unwrap();
    {
        let _ = write_txn.open_table(USERS_TABLE).unwrap();
        let _ = write_txn.open_table(RATES_TABLE).unwrap();
        let _ = write_txn.open_table(VOUCHERS_TABLE).unwrap();
        let _ = write_txn.open_table(CONFIG_TABLE).unwrap();
        let _ = write_txn.open_table(ADMIN_AUTH_TABLE).unwrap();
        let _ = write_txn.open_table(ADMIN_SESSIONS_TABLE).unwrap();
        let _ = write_txn.open_table(SALES_TABLE).unwrap();

        let _ = write_txn.open_table(SESSIONS_TABLE).unwrap();
        let _ = write_txn.open_table(DEVICE_SESSIONS_TABLE).unwrap();
        let _ = write_txn.open_table(BROWSER_TOKENS_TABLE).unwrap();
        let _ = write_txn
            .open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
            .unwrap();
        let _ = write_txn.open_table(CUSTOMERS_TABLE).unwrap();

        // Multi-vendo tables
        let _ = write_txn.open_table(VENDOS_TABLE).unwrap();
        let _ = write_txn.open_table(ACCESS_POINTS_TABLE).unwrap();
        let _ = write_txn.open_table(VENDO_CREDENTIALS_TABLE).unwrap();
        let _ = write_txn.open_table(VENDO_TRANSACTIONS_TABLE).unwrap();
        let _ = write_txn.open_table(VENDO_PAYMENT_DEDUP_TABLE).unwrap();
        let _ = write_txn.open_table(VENDO_SALES_ARCHIVE_TABLE).unwrap();
        let _ = write_txn.open_table(SYSTEM_TELEMETRY_TABLE).unwrap();
        let _ = write_txn.open_table(SYSTEM_LOGS_TABLE).unwrap();
        let _ = write_txn.open_table(VENDO_SEQUENCES_TABLE).unwrap();
        let _ = write_txn.open_table(VENDO_RESERVATIONS_TABLE).unwrap();
        let _ = write_txn.open_table(VENDO_COIN_CONFIG_TABLE).unwrap();
    }
    write_txn.commit().unwrap();

    DB.set(db).expect("Database was already initialized");
}

#[cfg(test)]
pub(crate) fn init_test_db_once() {
    static TEST_DB_INIT: OnceLock<()> = OnceLock::new();

    TEST_DB_INIT.get_or_init(|| {
        let db_path = std::env::temp_dir().join(format!(
            "librefi-tests-{}.redb",
            generate_secure_id().expect("Failed to generate test database ID")
        ));
        init_db(db_path.to_str().expect("Invalid test database path"));
    });
}

pub fn get_db() -> &'static Database {
    DB.get().expect("Database has not been initialized yet!")
}

pub fn current_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn generate_secure_id() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|e| format!("Secure random generation failed: {e}"))?;

    let mut output = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write;
        write!(&mut output, "{:02x}", byte).unwrap();
    }
    Ok(output)
}

pub fn generate_browser_token() -> Result<String, String> {
    generate_secure_id()
}

// Coin recovery codes use seven lowercase alphanumeric characters so they are distinct from six-character retail vouchers.
// Rejection sampling avoids modulo bias while retaining OS-backed randomness.
fn generate_coin_recovery_code() -> Result<String, String> {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut code = String::with_capacity(7);

    while code.len() < 7 {
        let mut sample = [0u8; 1];
        rand::rngs::OsRng
            .try_fill_bytes(&mut sample)
            .map_err(|e| format!("Secure voucher code generation failed: {e}"))?;

        if sample[0] < 252 {
            code.push(CHARS[(sample[0] % 36) as usize] as char);
        }
    }

    Ok(code)
}

pub fn hash_recovery_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut output = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        write!(&mut output, "{:02x}", byte).unwrap();
    }
    output
}
// Register a vendo and generate its individual device credential.
// The raw credential is returned once and is never stored in the database.
pub fn register_vendo(name: &str) -> Result<(Vendo, String), String> {
    let name = name.trim();

    if name.is_empty() || name.chars().count() > 64 {
        return Err("Vendo name must contain between 1 and 64 characters".to_string());
    }

    if name.chars().any(|character| character.is_control()) {
        return Err("Vendo name contains invalid characters".to_string());
    }

    let vendo_id = generate_secure_id()?;
    let device_credential = generate_secure_id()?;
    let credential_hash = hash_recovery_token(&device_credential);
    let now = current_timestamp();

    let vendo = Vendo {
        vendo_id: vendo_id.clone(),
        name: name.to_string(),
        enabled: true,
        created_at: now,
        physical_mac: None,
        static_ip: None,
    };

    let credential_record = VendoCredential {
        vendo_id: vendo_id.clone(),
        credential_hash,
        created_at: now,
        revoked_at: None,
    };

    let vendo_json = serde_json::to_string(&vendo).map_err(|error| error.to_string())?;

    let credential_json =
        serde_json::to_string(&credential_record).map_err(|error| error.to_string())?;

    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;

    {
        let mut vendos = write_txn
            .open_table(VENDOS_TABLE)
            .map_err(|error| error.to_string())?;

        if vendos
            .get(vendo_id.as_str())
            .map_err(|error| error.to_string())?
            .is_some()
        {
            return Err("Generated vendo ID already exists".to_string());
        }

        vendos
            .insert(vendo_id.as_str(), vendo_json.as_str())
            .map_err(|error| error.to_string())?;
    }

    {
        let mut credentials = write_txn
            .open_table(VENDO_CREDENTIALS_TABLE)
            .map_err(|error| error.to_string())?;

        if credentials
            .get(vendo_id.as_str())
            .map_err(|error| error.to_string())?
            .is_some()
        {
            return Err("Vendo credential already exists".to_string());
        }

        credentials
            .insert(vendo_id.as_str(), credential_json.as_str())
            .map_err(|error| error.to_string())?;
    }

    write_txn.commit().map_err(|error| error.to_string())?;

    Ok((vendo, device_credential))
}

fn ensure_customer_for_session(
    write_txn: &redb::WriteTransaction,
    session_id: &str,
    session: &mut Session,
    now: u64,
) -> Result<(), String> {
    let customer_id = match session.customer_id.clone() {
        Some(id) if !id.is_empty() => id,
        _ => generate_secure_id()?,
    };

    let mut customers = write_txn
        .open_table(CUSTOMERS_TABLE)
        .map_err(|e| e.to_string())?;

    let customer = match customers
        .get(customer_id.as_str())
        .map_err(|e| e.to_string())?
    {
        Some(value) => {
            let mut record: Customer =
                serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
            if record.customer_id != customer_id {
                return Err("Customer record ID mismatch".to_string());
            }
            record.active_session_id = session_id.to_string();
            record
        }
        None => Customer {
            customer_id: customer_id.clone(),
            created_at: now,
            active_session_id: session_id.to_string(),
        },
    };

    let customer_json = serde_json::to_string(&customer).map_err(|e| e.to_string())?;
    customers
        .insert(customer_id.as_str(), customer_json.as_str())
        .map_err(|e| e.to_string())?;

    session.customer_id = Some(customer_id);
    Ok(())
}

fn create_session_internal(
    session_id: &str,
    session: &Session,
    mac: Option<&str>,
    browser_token: &str,
) -> Result<(), String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|e| e.to_string())?;
    let token_hash = hash_recovery_token(browser_token);
    let mut session_record = session.clone();
    ensure_customer_for_session(
        &write_txn,
        session_id,
        &mut session_record,
        current_timestamp(),
    )?;
    let session_json = serde_json::to_string(&session_record).map_err(|e| e.to_string())?;

    {
        let mut sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;

        if sessions
            .get(session_id)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Err("Session ID already exists".to_string());
        }

        sessions
            .insert(session_id, session_json.as_str())
            .map_err(|e| e.to_string())?;
    }

    if let Some(mac) = mac {
        let mut devices = write_txn
            .open_table(DEVICE_SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;

        if devices.get(mac).map_err(|e| e.to_string())?.is_some() {
            return Err("Device is already linked to a session".to_string());
        }

        devices.insert(mac, session_id).map_err(|e| e.to_string())?;
    }

    {
        let mut tokens = write_txn
            .open_table(BROWSER_TOKENS_TABLE)
            .map_err(|e| e.to_string())?;

        if tokens
            .get(token_hash.as_str())
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Err("Browser token is already linked to a session".to_string());
        }

        tokens
            .insert(token_hash.as_str(), session_id)
            .map_err(|e| e.to_string())?;
    }

    write_txn.commit().map_err(|e| e.to_string())?;
    crate::utils::system_logs::log_event(
        "Info",
        "Customer sessions",
        "Session created",
        "session_store",
        "Success",
        "Customer session and recovery association created",
        Some(&format!("session_id={session_id}")),
    );
    Ok(())
}

/// Creates a session with a legacy device mapping. New customer identity flows
/// should use create_session_without_device so a MAC address is never identity.
pub fn create_session(
    session_id: &str,
    session: &Session,
    mac: &str,
    browser_token: &str,
) -> Result<(), String> {
    create_session_internal(session_id, session, Some(mac), browser_token)
}

/// Creates a session authenticated only by its browser recovery token.
pub fn create_session_without_device(
    session_id: &str,
    session: &Session,
    browser_token: &str,
) -> Result<(), String> {
    create_session_internal(session_id, session, None, browser_token)
}
fn constant_time_string_eq(left: &str, right: &str) -> bool {
    let left_bytes = left.as_bytes();
    let right_bytes = right.as_bytes();

    if left_bytes.len() != right_bytes.len() {
        return false;
    }

    let difference = left_bytes
        .iter()
        .zip(right_bytes.iter())
        .fold(0u8, |diff, (a, b)| diff | (a ^ b));

    difference == 0
}

pub fn revoke_vendo_credential(vendo_id: &str) -> Result<(), String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|e| e.to_string())?;

    let mut credentials = write_txn
        .open_table(VENDO_CREDENTIALS_TABLE)
        .map_err(|e| e.to_string())?;

    let mut record: VendoCredential = match credentials.get(vendo_id).map_err(|e| e.to_string())? {
        Some(value) => serde_json::from_str(value.value()).map_err(|e| e.to_string())?,
        None => return Err("Vendo credential not found".to_string()),
    };

    if record.revoked_at.is_none() {
        record.revoked_at = Some(current_timestamp());

        let record_json = serde_json::to_string(&record).map_err(|e| e.to_string())?;

        credentials
            .insert(vendo_id, record_json.as_str())
            .map_err(|e| e.to_string())?;
    }

    drop(credentials);

    write_txn.commit().map_err(|e| e.to_string())
}
pub fn rotate_vendo_credential(vendo_id: &str) -> Result<String, String> {
    let new_credential = generate_secure_id()?;
    let credential_hash = hash_recovery_token(&new_credential);
    let now = current_timestamp();

    let db = get_db();
    let write_txn = db.begin_write().map_err(|e| e.to_string())?;

    let mut credentials = write_txn
        .open_table(VENDO_CREDENTIALS_TABLE)
        .map_err(|e| e.to_string())?;

    let existing: VendoCredential = match credentials.get(vendo_id).map_err(|e| e.to_string())? {
        Some(value) => serde_json::from_str(value.value()).map_err(|e| e.to_string())?,
        None => return Err("Vendo credential not found".to_string()),
    };

    let replacement = VendoCredential {
        vendo_id: existing.vendo_id,
        credential_hash,
        created_at: now,
        revoked_at: None,
    };

    let replacement_json = serde_json::to_string(&replacement).map_err(|e| e.to_string())?;

    credentials
        .insert(vendo_id, replacement_json.as_str())
        .map_err(|e| e.to_string())?;

    drop(credentials);

    write_txn.commit().map_err(|e| e.to_string())?;

    Ok(new_credential)
}
pub fn get_vendo_auth_verifier(vendo_id: &str) -> Result<Option<[u8; 32]>, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|e| e.to_string())?;

    let credential_record = {
        let table = read_txn
            .open_table(VENDO_CREDENTIALS_TABLE)
            .map_err(|e| e.to_string())?;

        match table.get(vendo_id).map_err(|e| e.to_string())? {
            Some(value) => {
                serde_json::from_str::<VendoCredential>(value.value()).map_err(|e| e.to_string())?
            }
            None => return Ok(None),
        }
    };

    if credential_record.vendo_id != vendo_id || credential_record.revoked_at.is_some() {
        return Ok(None);
    }

    let vendo = {
        let table = read_txn
            .open_table(VENDOS_TABLE)
            .map_err(|e| e.to_string())?;

        match table.get(vendo_id).map_err(|e| e.to_string())? {
            Some(value) => {
                serde_json::from_str::<Vendo>(value.value()).map_err(|e| e.to_string())?
            }
            None => return Ok(None),
        }
    };

    if vendo.vendo_id != vendo_id {
        return Ok(None);
    }

    let hash = credential_record.credential_hash.as_bytes();

    if hash.len() != 64 {
        return Err("Stored vendo credential hash has an invalid length".to_string());
    }

    let mut verifier = [0u8; 32];

    for (index, chunk) in hash.chunks_exact(2).enumerate() {
        let hex = std::str::from_utf8(chunk)
            .map_err(|_| "Stored vendo credential hash is not valid hexadecimal".to_string())?;

        verifier[index] = u8::from_str_radix(hex, 16)
            .map_err(|_| "Stored vendo credential hash is not valid hexadecimal".to_string())?;
    }

    Ok(Some(verifier))
}
pub fn authenticate_vendo(vendo_id: &str, credential: &str) -> Result<Option<Vendo>, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|e| e.to_string())?;

    let credential_record = {
        let table = read_txn
            .open_table(VENDO_CREDENTIALS_TABLE)
            .map_err(|e| e.to_string())?;

        match table.get(vendo_id).map_err(|e| e.to_string())? {
            Some(value) => {
                serde_json::from_str::<VendoCredential>(value.value()).map_err(|e| e.to_string())?
            }
            None => return Ok(None),
        }
    };

    if credential_record.revoked_at.is_some() {
        return Ok(None);
    }

    let supplied_hash = hash_recovery_token(credential);

    if !constant_time_string_eq(&supplied_hash, &credential_record.credential_hash) {
        return Ok(None);
    }

    let table = read_txn
        .open_table(VENDOS_TABLE)
        .map_err(|e| e.to_string())?;

    match table.get(vendo_id).map_err(|e| e.to_string())? {
        Some(value) => {
            let vendo: Vendo = serde_json::from_str(value.value()).map_err(|e| e.to_string())?;

            if vendo.vendo_id != credential_record.vendo_id {
                return Ok(None);
            }

            Ok(Some(vendo))
        }
        None => Ok(None),
    }
}
pub fn get_vendo(vendo_id: &str) -> Result<Option<Vendo>, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|e| e.to_string())?;
    let table = read_txn
        .open_table(VENDOS_TABLE)
        .map_err(|e| e.to_string())?;

    match table.get(vendo_id).map_err(|e| e.to_string())? {
        Some(value) => serde_json::from_str(value.value())
            .map(Some)
            .map_err(|e| e.to_string()),
        None => Ok(None),
    }
}

pub fn list_vendos() -> Result<Vec<Vendo>, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|e| e.to_string())?;
    let table = read_txn
        .open_table(VENDOS_TABLE)
        .map_err(|e| e.to_string())?;

    let mut vendos = Vec::new();

    for entry in table.iter().map_err(|e| e.to_string())? {
        let (_, value) = entry.map_err(|e| e.to_string())?;
        let vendo: Vendo = serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
        vendos.push(vendo);
    }

    Ok(vendos)
}
pub fn list_available_vendos() -> Result<Vec<Vendo>, String> {
    let online_ids = crate::routes::ws::state::list_online_vendo_ids();

    let db = get_db();
    let read_txn = db.begin_read().map_err(|e| e.to_string())?;

    let vendos_table = read_txn
        .open_table(VENDOS_TABLE)
        .map_err(|e| e.to_string())?;

    let reservations_table = read_txn
        .open_table(VENDO_RESERVATIONS_TABLE)
        .map_err(|e| e.to_string())?;

    let mut available = Vec::new();

    for entry in vendos_table.iter().map_err(|e| e.to_string())? {
        let (key, value) = entry.map_err(|e| e.to_string())?;
        let vendo: Vendo = serde_json::from_str(value.value()).map_err(|e| e.to_string())?;

        if !vendo.enabled || !online_ids.contains(&vendo.vendo_id) {
            continue;
        }

        if reservations_table
            .get(key.value())
            .map_err(|e| e.to_string())?
            .is_some()
        {
            continue;
        }

        available.push(vendo);
    }

    Ok(available)
}
fn customer_session_can_reserve_vendo(session: &mut Session, now: u64) -> bool {
    session.settle(now);
    !session.paused
        && session.expired_at.is_none()
        && session.wifi_connected
        && session.disconnected_at.is_none()
}

pub fn reserve_vendo_for_session(
    vendo_id: &str,
    session_id: &str,
    mac: &str,
) -> Result<VendoReservation, String> {
    let result = crate::routes::ws::state::with_vendo_online(vendo_id, || {
        let db = get_db();
        let write_txn = db.begin_write().map_err(|e| e.to_string())?;

        let vendo_enabled = {
            let vendos = write_txn
                .open_table(VENDOS_TABLE)
                .map_err(|e| e.to_string())?;

            let vendo: Vendo = match vendos.get(vendo_id).map_err(|e| e.to_string())? {
                Some(value) => serde_json::from_str(value.value()).map_err(|e| e.to_string())?,
                None => return Err("Vendo not found".to_string()),
            };
            vendo.enabled
        };

        if !mac.is_empty() {
            let devices = write_txn
                .open_table(DEVICE_SESSIONS_TABLE)
                .map_err(|e| e.to_string())?;

            match devices.get(mac).map_err(|e| e.to_string())? {
                Some(value) if value.value() == session_id => {}
                _ => return Err("Customer session does not belong to this device".to_string()),
            }
        }

        {
            let reservations = write_txn
                .open_table(VENDO_RESERVATIONS_TABLE)
                .map_err(|e| e.to_string())?;
            if let Some(value) = reservations.get(vendo_id).map_err(|e| e.to_string())? {
                let existing: VendoReservation =
                    serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
                if existing.session_id == session_id {
                    // Existing reservations may be restored to drain pending
                    // payments even when the session or vendo is no longer eligible
                    // for a new reservation.
                    return Ok(existing);
                }
                return Err("Vendo is already reserved".to_string());
            }
        }

        if !vendo_enabled {
            return Err("Vendo is disabled".to_string());
        }

        {
            let sessions = write_txn
                .open_table(SESSIONS_TABLE)
                .map_err(|e| e.to_string())?;
            let value = sessions
                .get(session_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Customer session not found".to_string())?;
            let mut session: Session =
                serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
            if !customer_session_can_reserve_vendo(&mut session, current_timestamp()) {
                return Err("Customer session is not eligible for coin payment".to_string());
            }
        }

        let coin_settings = {
            let coin_config = write_txn
                .open_table(VENDO_COIN_CONFIG_TABLE)
                .map_err(|error| error.to_string())?;
            match coin_config
                .get(vendo_id)
                .map_err(|error| error.to_string())?
            {
                Some(value) => {
                    let encoded = value.value();
                    match serde_json::from_str::<VendoCoinSettings>(encoded) {
                        Ok(settings) => settings,
                        Err(_) => {
                            let legacy_value = encoded
                                .parse::<u32>()
                                .map_err(|error| format!("Invalid vendo coin settings: {error}"))?;
                            VendoCoinSettings {
                                coin_value_per_pulse: legacy_value,
                                ..VendoCoinSettings::default()
                            }
                        }
                    }
                }
                None => VendoCoinSettings::default(),
            }
        };

        let reservation = VendoReservation {
            vendo_id: vendo_id.to_string(),
            session_id: session_id.to_string(),
            mac: mac.to_string(),
            reserved_at: current_timestamp(),
            closing: false,
            coin_value_per_pulse: coin_settings.coin_value_per_pulse,
            pulse_debounce_ms: coin_settings.pulse_debounce_ms,
            pulse_batch_delay_ms: coin_settings.pulse_batch_delay_ms,
        };

        {
            let mut reservations = write_txn
                .open_table(VENDO_RESERVATIONS_TABLE)
                .map_err(|e| e.to_string())?;

            if reservations
                .get(vendo_id)
                .map_err(|e| e.to_string())?
                .is_some()
            {
                return Err("Vendo is already reserved".to_string());
            }

            for entry in reservations.iter().map_err(|e| e.to_string())? {
                let (_, value) = entry.map_err(|e| e.to_string())?;
                let existing: VendoReservation =
                    serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
                if existing.session_id == session_id {
                    return Err("Customer session already has a vendo reservation".to_string());
                }
            }

            let reservation_json =
                serde_json::to_string(&reservation).map_err(|e| e.to_string())?;

            reservations
                .insert(vendo_id, reservation_json.as_str())
                .map_err(|e| e.to_string())?;
        }

        write_txn.commit().map_err(|e| e.to_string())?;

        Ok(reservation)
    });

    match result {
        Some(result) => result,
        None => Err("Vendo is offline".to_string()),
    }
}
/// Reserve a vendo for a customer authenticated by its browser token.
/// The session ID is the reservation owner; a client MAC is not required.
pub fn reserve_vendo_for_customer_session(
    vendo_id: &str,
    session_id: &str,
) -> Result<VendoReservation, String> {
    reserve_vendo_for_session(vendo_id, session_id, "")
}

/// Read the per-vendo coin and pulse timing settings. Older numeric-only
/// records are migrated in memory with the default timing values.
pub fn get_vendo_coin_settings(vendo_id: &str) -> Result<VendoCoinSettings, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|error| error.to_string())?;
    let settings = read_txn
        .open_table(VENDO_COIN_CONFIG_TABLE)
        .map_err(|error| error.to_string())?;
    match settings.get(vendo_id).map_err(|error| error.to_string())? {
        Some(value) => {
            let encoded = value.value();
            match serde_json::from_str::<VendoCoinSettings>(encoded) {
                Ok(settings) => Ok(settings),
                Err(_) => {
                    let legacy_value = encoded
                        .parse::<u32>()
                        .map_err(|error| format!("Invalid vendo coin settings: {error}"))?;
                    Ok(VendoCoinSettings {
                        coin_value_per_pulse: legacy_value,
                        ..VendoCoinSettings::default()
                    })
                }
            }
        }
        None => Ok(VendoCoinSettings::default()),
    }
}

pub fn get_vendo_coin_value_per_pulse(vendo_id: &str) -> Result<u32, String> {
    Ok(get_vendo_coin_settings(vendo_id)?.coin_value_per_pulse)
}

/// Save all pulse settings. Values are captured into each new reservation.
pub fn set_vendo_coin_settings(
    vendo_id: &str,
    settings: VendoCoinSettings,
) -> Result<VendoCoinSettings, String> {
    if !(1..=1000).contains(&settings.coin_value_per_pulse) {
        return Err("Coin value per pulse must be between ₱1 and ₱1000".to_string());
    }
    if !(10..=500).contains(&settings.pulse_debounce_ms) {
        return Err("Pulse debounce must be between 10 and 500 ms".to_string());
    }
    if !(50..=1000).contains(&settings.pulse_batch_delay_ms) {
        return Err("Pulse batching delay must be between 50 and 1000 ms".to_string());
    }

    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    {
        let vendos = write_txn
            .open_table(VENDOS_TABLE)
            .map_err(|error| error.to_string())?;
        if vendos
            .get(vendo_id)
            .map_err(|error| error.to_string())?
            .is_none()
        {
            return Err("Vendo not found".to_string());
        }
    }
    let mut table = write_txn
        .open_table(VENDO_COIN_CONFIG_TABLE)
        .map_err(|error| error.to_string())?;
    let encoded = serde_json::to_string(&settings).map_err(|error| error.to_string())?;
    table
        .insert(vendo_id, encoded.as_str())
        .map_err(|error| error.to_string())?;
    drop(table);
    write_txn.commit().map_err(|error| error.to_string())?;
    Ok(settings)
}

pub fn set_vendo_coin_value_per_pulse(vendo_id: &str, value: u32) -> Result<u32, String> {
    let mut settings = get_vendo_coin_settings(vendo_id)?;
    settings.coin_value_per_pulse = value;
    Ok(set_vendo_coin_settings(vendo_id, settings)?.coin_value_per_pulse)
}

pub fn set_vendo_enabled(vendo_id: &str, enabled: bool) -> Result<Vendo, String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|e| e.to_string())?;

    let mut vendos = write_txn
        .open_table(VENDOS_TABLE)
        .map_err(|e| e.to_string())?;

    let mut vendo: Vendo = match vendos.get(vendo_id).map_err(|e| e.to_string())? {
        Some(value) => serde_json::from_str(value.value()).map_err(|e| e.to_string())?,
        None => return Err("Vendo not found".to_string()),
    };

    vendo.enabled = enabled;

    let vendo_json = serde_json::to_string(&vendo).map_err(|e| e.to_string())?;

    vendos
        .insert(vendo_id, vendo_json.as_str())
        .map_err(|e| e.to_string())?;

    drop(vendos);

    write_txn.commit().map_err(|e| e.to_string())?;
    crate::utils::system_logs::log_event(
        "Info",
        "Vendo monitoring",
        if enabled {
            "Vendo enabled"
        } else {
            "Vendo disabled"
        },
        "vendo_config",
        "Success",
        "Vendo availability setting changed",
        Some(&format!("vendo_id={vendo_id}")),
    );

    Ok(vendo)
}
pub fn rename_vendo(vendo_id: &str, name: &str) -> Result<Vendo, String> {
    let name = name.trim();

    if name.is_empty() || name.chars().count() > 64 {
        return Err("Vendo name must contain between 1 and 64 characters".to_string());
    }

    if name.chars().any(|character| character.is_control()) {
        return Err("Vendo name contains invalid characters".to_string());
    }

    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    let mut vendos = write_txn
        .open_table(VENDOS_TABLE)
        .map_err(|error| error.to_string())?;

    let mut vendo: Vendo = match vendos.get(vendo_id).map_err(|error| error.to_string())? {
        Some(value) => serde_json::from_str(value.value()).map_err(|error| error.to_string())?,
        None => return Err("Vendo not found".to_string()),
    };

    vendo.name = name.to_string();
    let vendo_json = serde_json::to_string(&vendo).map_err(|error| error.to_string())?;
    vendos
        .insert(vendo_id, vendo_json.as_str())
        .map_err(|error| error.to_string())?;

    drop(vendos);
    write_txn.commit().map_err(|error| error.to_string())?;
    Ok(vendo)
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct VendoIpRange {
    pub start_ip: String,
    pub end_ip: String,
}

impl Default for VendoIpRange {
    fn default() -> Self {
        Self {
            start_ip: "10.40.0.10".to_string(),
            end_ip: "10.40.0.50".to_string(),
        }
    }
}

fn validate_vendo_ip_range(range: &VendoIpRange) -> Result<(u32, u32), String> {
    let start: std::net::Ipv4Addr = range
        .start_ip
        .parse()
        .map_err(|_| "Vendo IP range start must be a valid IPv4 address".to_string())?;
    let end: std::net::Ipv4Addr = range
        .end_ip
        .parse()
        .map_err(|_| "Vendo IP range end must be a valid IPv4 address".to_string())?;
    let start_octets = start.octets();
    let end_octets = end.octets();
    if start_octets[..3] != end_octets[..3] || start_octets[..3] != VENDO_SUBNET_OCTETS {
        return Err("Vendo IP range must stay within the Vendo subnet 10.40.0.0/24".to_string());
    }
    let start_num = u32::from(start);
    let end_num = u32::from(end);
    if start_num > end_num {
        return Err("Vendo IP range start must not be greater than its end".to_string());
    }
    if start_octets[3] < 2 || end_octets[3] > 254 {
        return Err(
            "Vendo IP range cannot include the gateway, network, or broadcast address".to_string(),
        );
    }
    Ok((start_num, end_num))
}

pub fn get_vendo_ip_range() -> Result<VendoIpRange, String> {
    let txn = get_db().begin_read().map_err(|error| error.to_string())?;
    let table = txn
        .open_table(CONFIG_TABLE)
        .map_err(|error| error.to_string())?;
    let start = table
        .get("vendo_ip_range_start")
        .map_err(|error| error.to_string())?
        .map(|value| value.value().to_string());
    let end = table
        .get("vendo_ip_range_end")
        .map_err(|error| error.to_string())?
        .map(|value| value.value().to_string());
    match (start, end) {
        (Some(start_ip), Some(end_ip)) => {
            let range = VendoIpRange { start_ip, end_ip };
            validate_vendo_ip_range(&range)?;
            Ok(range)
        }
        (None, None) => Ok(VendoIpRange::default()),
        _ => Err("Stored Vendo IP range is incomplete; update the range in Admin".to_string()),
    }
}

pub fn set_vendo_ip_range(range: VendoIpRange) -> Result<VendoIpRange, String> {
    validate_vendo_ip_range(&range)?;
    let txn = get_db().begin_write().map_err(|error| error.to_string())?;
    {
        let mut table = txn
            .open_table(CONFIG_TABLE)
            .map_err(|error| error.to_string())?;
        table
            .insert("vendo_ip_range_start", range.start_ip.as_str())
            .map_err(|error| error.to_string())?;
        table
            .insert("vendo_ip_range_end", range.end_ip.as_str())
            .map_err(|error| error.to_string())?;
    }
    txn.commit().map_err(|error| error.to_string())?;
    Ok(range)
}

pub fn suggest_vendo_static_ip_in_range(
    range: &VendoIpRange,
    leased_ips: &std::collections::HashSet<String>,
) -> Result<Option<String>, String> {
    let (start, end) = validate_vendo_ip_range(range)?;
    let txn = get_db().begin_read().map_err(|error| error.to_string())?;
    let table = txn
        .open_table(VENDOS_TABLE)
        .map_err(|error| error.to_string())?;
    let mut used = std::collections::HashSet::new();
    used.extend(leased_ips.iter().cloned());
    for entry in table.iter().map_err(|error| error.to_string())? {
        let (_, value) = entry.map_err(|error| error.to_string())?;
        let vendo: Vendo =
            serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
        if let Some(ip) = vendo.static_ip {
            used.insert(ip);
        }
    }
    for candidate in start..=end {
        let ip = std::net::Ipv4Addr::from(candidate).to_string();
        if !used.contains(&ip) {
            return Ok(Some(ip));
        }
    }
    Ok(None)
}

/// Store the physical controller identity used for an optional DHCP reservation.
/// This MAC is deliberately separate from VendoReservation.mac, which belongs to a customer.
pub fn set_vendo_network_identity(
    vendo_id: &str,
    physical_mac: Option<&str>,
    static_ip: Option<&str>,
    openwrt_dhcp_range: Option<&VendoIpRange>,
    leased_ips: &std::collections::HashSet<String>,
) -> Result<Vendo, String> {
    let normalized_mac = match physical_mac
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => {
            let parts: Vec<&str> = value.split(':').collect();
            if parts.len() != 6
                || parts.iter().any(|part| {
                    part.len() != 2 || !part.chars().all(|character| character.is_ascii_hexdigit())
                })
            {
                return Err(
                    "Enter the physical Vendo MAC address in AA:BB:CC:DD:EE:FF format".to_string(),
                );
            }
            Some(
                parts
                    .iter()
                    .map(|part| part.to_ascii_lowercase())
                    .collect::<Vec<_>>()
                    .join(":"),
            )
        }
        None => None,
    };
    let normalized_ip = match static_ip.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => {
            let parsed: std::net::Ipv4Addr = value
                .parse()
                .map_err(|_| "Enter a valid IPv4 address for the Vendo".to_string())?;
            if parsed.is_unspecified() || parsed.is_broadcast() || parsed.is_multicast() {
                return Err(
                    "The Vendo IP address cannot be unspecified, broadcast, or multicast"
                        .to_string(),
                );
            }
            Some(parsed.to_string())
        }
        None => None,
    };
    if normalized_mac.is_some() != normalized_ip.is_some() {
        return Err(
            "A physical MAC address and static IP address must be assigned together".to_string(),
        );
    }
    if let Some(ip) = normalized_ip.as_deref() {
        let range = openwrt_dhcp_range.ok_or_else(|| {
            "The Vendo DHCP range is not detected in OpenWrt. Configure the Vendo DHCP scope before assigning an IP.".to_string()
        })?;
        let (start, end) = validate_vendo_ip_range(range)?;
        let address: std::net::Ipv4Addr = ip
            .parse()
            .map_err(|_| "Invalid Vendo IP address".to_string())?;
        let numeric = u32::from(address);
        if numeric < start || numeric > end {
            return Err(format!(
                "Vendo IP must be within the OpenWrt DHCP range {}–{}",
                range.start_ip, range.end_ip
            ));
        }
        if leased_ips.contains(ip) {
            return Err(
                "That IP address currently has an active DHCP lease. Choose an unused address."
                    .to_string(),
            );
        }
    }

    let write_txn = get_db().begin_write().map_err(|error| error.to_string())?;
    let mut vendos = write_txn
        .open_table(VENDOS_TABLE)
        .map_err(|error| error.to_string())?;
    let mut target: Vendo = match vendos.get(vendo_id).map_err(|error| error.to_string())? {
        Some(value) => serde_json::from_str(value.value()).map_err(|error| error.to_string())?,
        None => return Err("Vendo not found".to_string()),
    };

    for entry in vendos.iter().map_err(|error| error.to_string())? {
        let (key, value) = entry.map_err(|error| error.to_string())?;
        if key.value() == vendo_id {
            continue;
        }
        let other: Vendo =
            serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
        if normalized_mac.is_some() && other.physical_mac.as_deref() == normalized_mac.as_deref() {
            return Err(
                "That physical MAC address is already assigned to another Vendo".to_string(),
            );
        }
        if normalized_ip.is_some() && other.static_ip.as_deref() == normalized_ip.as_deref() {
            return Err("That static IP address is already assigned to another Vendo".to_string());
        }
    }

    target.physical_mac = normalized_mac;
    target.static_ip = normalized_ip;
    let json = serde_json::to_string(&target).map_err(|error| error.to_string())?;
    vendos
        .insert(vendo_id, json.as_str())
        .map_err(|error| error.to_string())?;
    drop(vendos);
    write_txn.commit().map_err(|error| error.to_string())?;
    Ok(target)
}

pub fn release_vendo_reservation(session_id: &str, mac: &str) -> Result<bool, String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|e| e.to_string())?;

    let mut reservations = write_txn
        .open_table(VENDO_RESERVATIONS_TABLE)
        .map_err(|e| e.to_string())?;

    let mut matching_vendo_ids = Vec::new();

    for entry in reservations.iter().map_err(|e| e.to_string())? {
        let (key, value) = entry.map_err(|e| e.to_string())?;
        let reservation: VendoReservation =
            serde_json::from_str(value.value()).map_err(|e| e.to_string())?;

        if reservation.session_id == session_id && (mac.is_empty() || reservation.mac == mac) {
            matching_vendo_ids.push(key.value().to_string());
        }
    }

    for vendo_id in &matching_vendo_ids {
        reservations
            .remove(vendo_id.as_str())
            .map_err(|e| e.to_string())?;
    }

    drop(reservations);

    write_txn.commit().map_err(|e| e.to_string())?;

    Ok(!matching_vendo_ids.is_empty())
}
/// Mark a customer's reservation as closing. The acceptor must close immediately,
/// but the reservation remains assigned until the authenticated vendo drains its
/// durable pending-payment queue and confirms RESERVATION_DRAINED.
pub fn mark_vendo_reservation_closing_for_session(session_id: &str) -> Result<bool, String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    let mut reservations = write_txn
        .open_table(VENDO_RESERVATIONS_TABLE)
        .map_err(|error| error.to_string())?;
    let mut matching = Vec::new();

    for entry in reservations.iter().map_err(|error| error.to_string())? {
        let (key, value) = entry.map_err(|error| error.to_string())?;
        let mut reservation: VendoReservation =
            serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
        if reservation.session_id == session_id {
            reservation.closing = true;
            matching.push((key.value().to_string(), reservation));
        }
    }

    for (vendo_id, reservation) in &matching {
        let encoded = serde_json::to_string(reservation).map_err(|error| error.to_string())?;
        reservations
            .insert(vendo_id.as_str(), encoded.as_str())
            .map_err(|error| error.to_string())?;
    }

    drop(reservations);
    write_txn.commit().map_err(|error| error.to_string())?;
    Ok(!matching.is_empty())
}

/// Mark a vendo's active reservation as closing so the acceptor shuts down
/// and the firmware can drain durable pending payments before deletion.
pub fn mark_vendo_reservation_closing(vendo_id: &str) -> Result<bool, String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    let existing_reservation = {
        let reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|error| error.to_string())?;
        reservations
            .get(vendo_id)
            .map_err(|error| error.to_string())?
            .map(|value| value.value().to_string())
    };

    let Some(existing_reservation) = existing_reservation else {
        write_txn.commit().map_err(|error| error.to_string())?;
        return Ok(false);
    };

    let mut reservation: VendoReservation =
        serde_json::from_str(&existing_reservation).map_err(|error| error.to_string())?;
    reservation.closing = true;
    let encoded = serde_json::to_string(&reservation).map_err(|error| error.to_string())?;

    {
        let mut reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|error| error.to_string())?;
        reservations
            .insert(vendo_id, encoded.as_str())
            .map_err(|error| error.to_string())?;
    }

    write_txn.commit().map_err(|error| error.to_string())?;
    Ok(true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VendoReservationDrainResult {
    Released,
    AlreadyReleased,
    NotReleased,
}

/// Release only the matching closing reservation after the device confirms
/// that every durable payment event for that reservation has been acknowledged.
pub fn complete_vendo_reservation_drain(
    vendo_id: &str,
    session_id: &str,
) -> Result<VendoReservationDrainResult, String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    let mut reservations = write_txn
        .open_table(VENDO_RESERVATIONS_TABLE)
        .map_err(|error| error.to_string())?;

    let reservation = {
        let value = reservations
            .get(vendo_id)
            .map_err(|error| error.to_string())?;
        match value {
            Some(value) => Some(
                serde_json::from_str::<VendoReservation>(value.value())
                    .map_err(|error| error.to_string())?,
            ),
            None => None,
        }
    };

    let result = match reservation {
        None => VendoReservationDrainResult::AlreadyReleased,
        Some(reservation) if reservation.session_id != session_id => {
            // A newer reservation belongs to another session. The old
            // session's reservation is already gone; never remove the new one.
            VendoReservationDrainResult::AlreadyReleased
        }
        Some(reservation) if !reservation.closing => VendoReservationDrainResult::NotReleased,
        Some(_) => {
            reservations
                .remove(vendo_id)
                .map_err(|error| error.to_string())?;
            VendoReservationDrainResult::Released
        }
    };

    drop(reservations);
    write_txn.commit().map_err(|error| error.to_string())?;
    Ok(result)
}

/// Release a reservation using the authenticated customer session ID.
pub fn release_vendo_reservation_for_session(session_id: &str) -> Result<bool, String> {
    release_vendo_reservation(session_id, "")
}

pub fn get_vendo_reservation_for_session(
    session_id: &str,
) -> Result<Option<VendoReservation>, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|e| e.to_string())?;
    let reservations = read_txn
        .open_table(VENDO_RESERVATIONS_TABLE)
        .map_err(|e| e.to_string())?;

    for entry in reservations.iter().map_err(|e| e.to_string())? {
        let (_, value) = entry.map_err(|e| e.to_string())?;
        let reservation: VendoReservation =
            serde_json::from_str(value.value()).map_err(|e| e.to_string())?;

        if reservation.session_id == session_id {
            return Ok(Some(reservation));
        }
    }

    Ok(None)
}

/// Returns the next expected payment sequence for a vendo.
pub fn next_vendo_payment_sequence(vendo_id: &str) -> Result<u64, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|error| error.to_string())?;
    let sequences = read_txn
        .open_table(VENDO_SEQUENCES_TABLE)
        .map_err(|error| error.to_string())?;

    match sequences.get(vendo_id).map_err(|error| error.to_string())? {
        Some(value) => {
            let previous: VendoSequence =
                serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
            if previous.vendo_id != vendo_id {
                return Err("Vendo sequence record ID mismatch".to_string());
            }
            previous
                .sequence
                .checked_add(1)
                .ok_or_else(|| "Vendo sequence number exhausted".to_string())
        }
        None => Ok(1),
    }
}

/// Looks up the active customer reservation for a specific vendo.
pub fn get_vendo_reservation_for_vendo(vendo_id: &str) -> Result<Option<VendoReservation>, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|e| e.to_string())?;
    let reservations = read_txn
        .open_table(VENDO_RESERVATIONS_TABLE)
        .map_err(|e| e.to_string())?;

    match reservations.get(vendo_id).map_err(|e| e.to_string())? {
        Some(value) => {
            let reservation: VendoReservation =
                serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
            if reservation.vendo_id != vendo_id {
                return Err("Vendo reservation ID mismatch".to_string());
            }
            Ok(Some(reservation))
        }
        None => Ok(None),
    }
}
pub fn get_session(session_id: &str) -> Result<Option<Session>, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|e| e.to_string())?;
    let table = read_txn
        .open_table(SESSIONS_TABLE)
        .map_err(|e| e.to_string())?;

    match table.get(session_id).map_err(|e| e.to_string())? {
        Some(value) => serde_json::from_str(value.value())
            .map(Some)
            .map_err(|e| e.to_string()),
        None => Ok(None),
    }
}

/// Returns customer sessions for gateway-side traffic monitoring.
pub fn list_customer_sessions() -> Result<Vec<(String, Session)>, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|error| error.to_string())?;
    let table = read_txn
        .open_table(SESSIONS_TABLE)
        .map_err(|error| error.to_string())?;

    table
        .iter()
        .map_err(|error| error.to_string())?
        .map(|entry| {
            let (key, value) = entry.map_err(|error| error.to_string())?;
            let session = serde_json::from_str::<Session>(value.value())
                .map_err(|error| error.to_string())?;
            Ok((key.value().to_string(), session))
        })
        .collect()
}

/// Refreshes the observed LAN address after an authenticated customer request.
/// The IP is a traffic-monitoring hint, never an identity credential.
pub fn update_customer_session_ip(session_id: &str, ip: &str) -> Result<(), String> {
    let Ok(parsed_ip) = ip.parse::<std::net::Ipv4Addr>() else {
        return Ok(());
    };

    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    let mut session = {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        let value = sessions
            .get(session_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "Customer session not found".to_string())?;
        serde_json::from_str::<Session>(value.value()).map_err(|error| error.to_string())?
    };
    let current_ip = session.ip.parse::<std::net::Ipv4Addr>().ok();
    if current_ip == Some(parsed_ip) {
        return Ok(());
    }
    session.ip = parsed_ip.to_string();
    let json = serde_json::to_string(&session).map_err(|error| error.to_string())?;
    {
        let mut sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        sessions
            .insert(session_id, json.as_str())
            .map_err(|error| error.to_string())?;
    }
    write_txn.commit().map_err(|error| error.to_string())
}

/// Permanently deletes one customer session and revokes all credentials tied to it.
pub fn delete_customer_session(session_id: &str) -> Result<(), String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;

    {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        if sessions
            .get(session_id)
            .map_err(|error| error.to_string())?
            .is_none()
        {
            return Err("Customer session not found".to_string());
        }
    }

    {
        let reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|error| error.to_string())?;
        for entry in reservations.iter().map_err(|error| error.to_string())? {
            let (_, value) = entry.map_err(|error| error.to_string())?;
            let reservation: VendoReservation =
                serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
            if reservation.session_id == session_id {
                return Err("Customer session has a pending vendo payment drain; retry deletion after the vendo confirms RESERVATION_DRAINED".to_string());
            }
        }
    }

    let active_device_keys_before_delete = {
        let keys = write_txn
            .open_table(crate::utils::customer_identity::CUSTOMER_DEVICE_KEYS_TABLE)
            .map_err(|error| error.to_string())?;
        keys.iter()
            .map_err(|error| error.to_string())?
            .map(|entry| {
                let (_, value) = entry.map_err(|error| error.to_string())?;
                let record: serde_json::Value =
                    serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
                Ok::<usize, String>(usize::from(
                    record.get("session_id").and_then(serde_json::Value::as_str)
                        == Some(session_id)
                        && record
                            .get("revoked_at")
                            .is_none_or(serde_json::Value::is_null),
                ))
            })
            .try_fold(0usize, |total, count| count.map(|count| total + count))?
    };
    crate::debug_eprintln!(
        "Admin customer deletion: target_session_active_device_keys={}",
        active_device_keys_before_delete
    );

    crate::utils::customer_identity::revoke_customer_credentials_in_transaction(
        &write_txn, session_id,
    )?;

    let active_device_keys_after_revoke = {
        let keys = write_txn
            .open_table(crate::utils::customer_identity::CUSTOMER_DEVICE_KEYS_TABLE)
            .map_err(|error| error.to_string())?;
        keys.iter()
            .map_err(|error| error.to_string())?
            .map(|entry| {
                let (_, value) = entry.map_err(|error| error.to_string())?;
                let record: serde_json::Value =
                    serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
                Ok::<usize, String>(usize::from(
                    record.get("session_id").and_then(serde_json::Value::as_str)
                        == Some(session_id)
                        && record
                            .get("revoked_at")
                            .is_none_or(serde_json::Value::is_null),
                ))
            })
            .try_fold(0usize, |total, count| count.map(|count| total + count))?
    };
    crate::debug_eprintln!(
        "Admin customer deletion: target_session_active_device_keys_after_revoke={}",
        active_device_keys_after_revoke
    );

    let device_macs = {
        let devices = write_txn
            .open_table(DEVICE_SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        devices
            .iter()
            .map_err(|error| error.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|error| error.to_string())?;
                Ok(if value.value() == session_id {
                    Some(key.value().to_string())
                } else {
                    None
                })
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    };
    {
        let mut devices = write_txn
            .open_table(DEVICE_SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        for mac in device_macs {
            devices
                .remove(mac.as_str())
                .map_err(|error| error.to_string())?;
        }
    }

    let reservation_ids = {
        let reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|error| error.to_string())?;
        reservations
            .iter()
            .map_err(|error| error.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|error| error.to_string())?;
                let reservation: VendoReservation =
                    serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
                Ok(if reservation.session_id == session_id {
                    Some(key.value().to_string())
                } else {
                    None
                })
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    };
    {
        let mut reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|error| error.to_string())?;
        for vendo_id in reservation_ids {
            reservations
                .remove(vendo_id.as_str())
                .map_err(|error| error.to_string())?;
        }
    }

    let customer_ids = {
        let customers = write_txn
            .open_table(CUSTOMERS_TABLE)
            .map_err(|error| error.to_string())?;
        customers
            .iter()
            .map_err(|error| error.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|error| error.to_string())?;
                let customer: Customer =
                    serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
                Ok(if customer.active_session_id == session_id {
                    Some(key.value().to_string())
                } else {
                    None
                })
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    };
    {
        let mut customers = write_txn
            .open_table(CUSTOMERS_TABLE)
            .map_err(|error| error.to_string())?;
        for customer_id in customer_ids {
            customers
                .remove(customer_id.as_str())
                .map_err(|error| error.to_string())?;
        }
    }
    {
        let mut sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        sessions
            .remove(session_id)
            .map_err(|error| error.to_string())?;
    }

    write_txn.commit().map_err(|error| error.to_string())
}

/// Deletes a vendo registration and its active credential/reservation.
/// Payment transaction history is retained for audit purposes.
pub fn delete_vendo(vendo_id: &str) -> Result<(), String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;

    {
        let reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|error| error.to_string())?;
        if reservations
            .get(vendo_id)
            .map_err(|error| error.to_string())?
            .is_some()
        {
            return Err("Vendo has a pending payment drain; retry deletion after the vendo confirms RESERVATION_DRAINED".to_string());
        }
    }
    {
        let mut vendos = write_txn
            .open_table(VENDOS_TABLE)
            .map_err(|error| error.to_string())?;
        if vendos
            .remove(vendo_id)
            .map_err(|error| error.to_string())?
            .is_none()
        {
            return Err("Vendo not found".to_string());
        }
    }
    {
        let mut credentials = write_txn
            .open_table(VENDO_CREDENTIALS_TABLE)
            .map_err(|error| error.to_string())?;
        credentials
            .remove(vendo_id)
            .map_err(|error| error.to_string())?;
    }
    {
        let mut reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|error| error.to_string())?;
        reservations
            .remove(vendo_id)
            .map_err(|error| error.to_string())?;
    }
    write_txn.commit().map_err(|error| error.to_string())
}

pub fn find_session_by_mac(mac: &str) -> Result<Option<String>, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|e| e.to_string())?;
    let table = read_txn
        .open_table(DEVICE_SESSIONS_TABLE)
        .map_err(|e| e.to_string())?;

    table
        .get(mac)
        .map_err(|e| e.to_string())
        .map(|value| value.map(|v| v.value().to_string()))
}

/// Associates a MAC address with a session only when it has never been
/// associated with another session. Existing associations are never replaced
/// by a new browser's automatically-created session.
pub fn bind_device_to_session_if_unclaimed(session_id: &str, mac: &str) -> Result<bool, String> {
    let normalized_mac = mac.trim().to_ascii_lowercase();
    if !valid_mac_address(&normalized_mac) {
        return Ok(false);
    }

    let db = get_db();
    let write_txn = db.begin_write().map_err(|e| e.to_string())?;

    {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;
        if sessions
            .get(session_id)
            .map_err(|e| e.to_string())?
            .is_none()
        {
            return Err("Session not found".to_string());
        }
    }

    {
        let mut devices = write_txn
            .open_table(DEVICE_SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;
        let existing_session_id = devices
            .get(normalized_mac.as_str())
            .map_err(|e| e.to_string())?
            .map(|existing| existing.value().to_string());

        match existing_session_id.as_deref() {
            Some(existing) if existing == session_id => {}
            Some(_) => return Ok(false),
            None => {
                devices
                    .insert(normalized_mac.as_str(), session_id)
                    .map_err(|e| e.to_string())?;
            }
        }
    }

    write_txn.commit().map_err(|e| e.to_string())?;
    Ok(true)
}

fn valid_mac_address(mac: &str) -> bool {
    let parts: Vec<&str> = mac.split(':').collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|part| part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// Reassign a device only after its previous session has no remaining credit
/// and its Wi-Fi disconnect grace period has ended. The old session record is
/// retained for voucher and sales history.
pub fn replace_device_session_if_inactive(
    mac: &str,
    new_session_id: &str,
    now: u64,
) -> Result<bool, String> {
    let normalized_mac = mac.trim().to_ascii_lowercase();
    if !valid_mac_address(&normalized_mac) {
        return Ok(false);
    }

    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;

    {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        if sessions
            .get(new_session_id)
            .map_err(|error| error.to_string())?
            .is_none()
        {
            return Err("New session not found".to_string());
        }
    }

    let previous_session_id = {
        let devices = write_txn
            .open_table(DEVICE_SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        devices
            .get(normalized_mac.as_str())
            .map_err(|error| error.to_string())?
            .map(|value| value.value().to_string())
    };

    if previous_session_id.as_deref() == Some(new_session_id) {
        return Ok(true);
    }

    if let Some(previous_id) = previous_session_id {
        let mut previous_session = {
            let sessions = write_txn
                .open_table(SESSIONS_TABLE)
                .map_err(|error| error.to_string())?;
            let Some(value) = sessions
                .get(previous_id.as_str())
                .map_err(|error| error.to_string())?
            else {
                return Ok(false);
            };
            serde_json::from_str::<Session>(value.value()).map_err(|error| error.to_string())?
        };

        previous_session.settle(now);
        // Only the recorded disconnect timestamp can keep a zero-credit
        // session in its recovery grace period. wifi_connected may be stale.
        let within_disconnect_grace =
            previous_session
                .disconnected_at
                .is_some_and(|disconnected_at| {
                    now.saturating_sub(disconnected_at) < configured_wifi_grace_seconds()
                });
        if previous_session.remaining_seconds > 0 || within_disconnect_grace {
            return Ok(false);
        }

        let encoded =
            serde_json::to_string(&previous_session).map_err(|error| error.to_string())?;
        let mut sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        sessions
            .insert(previous_id.as_str(), encoded.as_str())
            .map_err(|error| error.to_string())?;
    }

    {
        let mut devices = write_txn
            .open_table(DEVICE_SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        devices
            .insert(normalized_mac.as_str(), new_session_id)
            .map_err(|error| error.to_string())?;
    }

    write_txn.commit().map_err(|error| error.to_string())?;
    Ok(true)
}

pub fn find_session_by_browser_token(token: &str) -> Result<Option<String>, String> {
    let db = get_db();
    let read_txn = db.begin_read().map_err(|e| e.to_string())?;
    let table = read_txn
        .open_table(BROWSER_TOKENS_TABLE)
        .map_err(|e| e.to_string())?;

    let token_hash = hash_recovery_token(token);
    table
        .get(token_hash.as_str())
        .map_err(|e| e.to_string())
        .map(|value| value.map(|v| v.value().to_string()))
}

pub fn link_device_and_browser_to_session(
    session_id: &str,
    mac: &str,
    browser_token: &str,
) -> Result<(), String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|e| e.to_string())?;
    let token_hash = hash_recovery_token(browser_token);

    {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;

        if sessions
            .get(session_id)
            .map_err(|e| e.to_string())?
            .is_none()
        {
            return Err("Session not found".to_string());
        }
    }

    {
        let mut tokens = write_txn
            .open_table(BROWSER_TOKENS_TABLE)
            .map_err(|e| e.to_string())?;

        if let Some(existing) = tokens.get(token_hash.as_str()).map_err(|e| e.to_string())? {
            if existing.value() != session_id {
                return Err("Browser token already belongs to another session".to_string());
            }
        }

        tokens
            .insert(token_hash.as_str(), session_id)
            .map_err(|e| e.to_string())?;
    }

    {
        let mut devices = write_txn
            .open_table(DEVICE_SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;

        if let Some(existing) = devices.get(mac).map_err(|e| e.to_string())? {
            if existing.value() != session_id {
                return Err("Device is already linked to another session".to_string());
            }
        }

        devices.insert(mac, session_id).map_err(|e| e.to_string())?;
    }

    // When this MAC belongs to a registered physical device, bind the new
    // browser token to that same logical identity. Ambiguous or unknown MACs
    // must not silently become an identity for a multi-device session.
    let registered_key =
        crate::utils::customer_identity::registered_device_key_for_mac_in_transaction(
            &write_txn, session_id, mac,
        )?;
    let has_registered_keys = {
        let keys = write_txn
            .open_table(crate::utils::customer_identity::CUSTOMER_DEVICE_KEYS_TABLE)
            .map_err(|e| e.to_string())?;
        keys.iter()
            .map_err(|e| e.to_string())?
            .map(|entry| {
                let (_, value) = entry.map_err(|e| e.to_string())?;
                let record: crate::utils::customer_identity::CustomerDeviceKey =
                    serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
                Ok(record.session_id == session_id && record.revoked_at.is_none())
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .any(|matches| matches)
    };
    if has_registered_keys && registered_key.is_none() {
        return Err("MAC does not identify one registered device in this session".to_string());
    }
    if let Some(key_hash) = registered_key {
        let mut mappings = write_txn
            .open_table(crate::utils::customer_identity::CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
            .map_err(|e| e.to_string())?;
        mappings
            .insert(token_hash.as_str(), key_hash.as_str())
            .map_err(|e| e.to_string())?;
    }

    write_txn.commit().map_err(|e| e.to_string())
}
pub fn settle_and_get_session(session_id: &str, now: u64) -> Result<Option<Session>, String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|e| e.to_string())?;

    let mut session = {
        let table = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;

        match table.get(session_id).map_err(|e| e.to_string())? {
            Some(value) => {
                serde_json::from_str::<Session>(value.value()).map_err(|e| e.to_string())?
            }
            None => return Ok(None),
        }
    };

    // One-time migration for records created before last_activity_at existed.
    // Do not refresh this value on subsequent status polls.
    if session.last_activity_at == 0 {
        session.last_activity_at = now;
    }
    session.settle(now);

    let session_json = serde_json::to_string(&session).map_err(|e| e.to_string())?;

    {
        let mut table = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;

        table
            .insert(session_id, session_json.as_str())
            .map_err(|e| e.to_string())?;
    }

    // Stop accepting new pulses when a session expires, but retain its
    // reservation until the authenticated vendo acknowledges that its durable
    // pending-payment queue has drained.
    if session.remaining_seconds == 0 {
        let matching_reservations = {
            let reservations = write_txn
                .open_table(VENDO_RESERVATIONS_TABLE)
                .map_err(|e| e.to_string())?;

            reservations
                .iter()
                .map_err(|e| e.to_string())?
                .map(|entry| {
                    let (key, value) = entry.map_err(|e| e.to_string())?;
                    let mut reservation: VendoReservation =
                        serde_json::from_str(value.value()).map_err(|e| e.to_string())?;

                    if reservation.session_id == session_id {
                        reservation.closing = true;
                        Ok(Some((key.value().to_string(), reservation)))
                    } else {
                        Ok(None)
                    }
                })
                .collect::<Result<Vec<_>, String>>()?
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
        };

        let mut reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|e| e.to_string())?;

        for (vendo_id, reservation) in matching_reservations {
            let encoded = serde_json::to_string(&reservation).map_err(|e| e.to_string())?;
            reservations
                .insert(vendo_id.as_str(), encoded.as_str())
                .map_err(|e| e.to_string())?;
        }
    }
    write_txn.commit().map_err(|e| e.to_string())?;

    Ok(Some(session))
}
/// Persist customer WebSocket connectivity so voucher recovery can enforce
/// the seven-minute disconnect grace period.
pub fn set_session_wifi_connected(session_id: &str, connected: bool) -> Result<(), String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    let now = current_timestamp();

    let mut session = {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        let value = sessions
            .get(session_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "Customer session not found".to_string())?;
        serde_json::from_str::<Session>(value.value()).map_err(|error| error.to_string())?
    };

    session.set_wifi_connected(connected, now);
    let session_json = serde_json::to_string(&session).map_err(|error| error.to_string())?;
    {
        let mut sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        sessions
            .insert(session_id, session_json.as_str())
            .map_err(|error| error.to_string())?;
    }

    write_txn.commit().map_err(|error| error.to_string())?;
    let context = session
        .session_voucher_reference
        .as_deref()
        .map(|reference| format!("session_id={session_id}; voucher_ref={reference}"))
        .unwrap_or_else(|| format!("session_id={session_id}"));
    crate::utils::system_logs::log_event(
        "Info",
        "Customer sessions",
        if connected {
            "Session connected"
        } else {
            "Session disconnected"
        },
        "session_store",
        "Success",
        "Customer Wi-Fi connection state changed",
        Some(&context),
    );
    Ok(())
}

/// Reconnect a session after the caller has authenticated its existing
/// browser token or registered device identity. A paused session is resumed
/// only while it still has valid, unexpired voucher time.
pub fn reconnect_authenticated_customer_session(
    session_id: &str,
    now: u64,
) -> Result<Session, String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    let mut session = {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        let value = sessions
            .get(session_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "Customer session not found".to_string())?;
        serde_json::from_str::<Session>(value.value()).map_err(|error| error.to_string())?
    };

    session.settle(now);
    if session.paused {
        if session.remaining_seconds == 0 || session.expired_at.is_some() {
            return Err("Customer session has expired and cannot be resumed".to_string());
        }
        session.set_paused(false, now);
    }
    session.set_wifi_connected(true, now);

    let encoded = serde_json::to_string(&session).map_err(|error| error.to_string())?;
    {
        let mut sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        sessions
            .insert(session_id, encoded.as_str())
            .map_err(|error| error.to_string())?;
    }
    write_txn.commit().map_err(|error| error.to_string())?;
    Ok(session)
}

/// Automatically pause a shared customer session after every registered
/// device has remained inactive for the full configured Wi-Fi grace period.
/// Session::set_paused settles the remaining grace-period charge exactly once.
pub fn auto_pause_disconnected_customer_sessions() -> Result<Vec<String>, String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    let now = current_timestamp();
    let grace_seconds = configured_wifi_grace_seconds();

    let updates = {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        sessions
            .iter()
            .map_err(|error| error.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|error| error.to_string())?;
                let mut session: Session =
                    serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
                let grace_elapsed = session.disconnected_at.is_some_and(|disconnected_at| {
                    now.saturating_sub(disconnected_at) >= grace_seconds
                });
                if !session.paused && !session.wifi_connected && grace_elapsed {
                    session.set_paused(true, now);
                    let encoded =
                        serde_json::to_string(&session).map_err(|error| error.to_string())?;
                    Ok(Some((key.value().to_string(), encoded)))
                } else {
                    Ok(None)
                }
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    };

    let mut paused_ids = Vec::with_capacity(updates.len());
    {
        let mut sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        for (session_id, encoded) in updates {
            sessions
                .insert(session_id.as_str(), encoded.as_str())
                .map_err(|error| error.to_string())?;
            paused_ids.push(session_id);
        }
    }

    write_txn.commit().map_err(|error| error.to_string())?;
    Ok(paused_ids)
}

/// A process restart drops all in-memory WebSocket connections. Mark any
/// persisted connected sessions disconnected at startup, beginning a fresh
/// grace window without charging time while the server was offline.
pub fn mark_all_customer_sessions_disconnected() -> Result<(), String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    let now = current_timestamp();

    let updates = {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        sessions
            .iter()
            .map_err(|error| error.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|error| error.to_string())?;
                let session: Session =
                    serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
                Ok(if session.wifi_connected {
                    let mut disconnected = session;
                    disconnected.wifi_connected = false;
                    disconnected.disconnected_at = Some(now);
                    disconnected.last_accounted_at = now;
                    Some((key.value().to_string(), disconnected))
                } else {
                    None
                })
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    };

    {
        let mut sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        for (session_id, session) in updates {
            let session_json =
                serde_json::to_string(&session).map_err(|error| error.to_string())?;
            sessions
                .insert(session_id.as_str(), session_json.as_str())
                .map_err(|error| error.to_string())?;
        }
    }

    write_txn.commit().map_err(|error| error.to_string())
}

pub fn credit_session_for_payment(
    session_id: &str,
    mac: &str,
    seconds: u64,
    sale_amount: Option<u32>,
) -> Result<(String, Session, Option<String>), String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|e| e.to_string())?;

    let result = credit_session_for_payment_in_transaction(
        &write_txn,
        session_id,
        Some(mac),
        seconds,
        sale_amount,
    )?;

    write_txn.commit().map_err(|e| e.to_string())?;

    Ok(result)
}

fn credit_session_for_payment_in_transaction(
    write_txn: &redb::WriteTransaction,
    session_id: &str,
    mac: Option<&str>,
    seconds: u64,
    sale_amount: Option<u32>,
) -> Result<(String, Session, Option<String>), String> {
    let now = current_timestamp();

    // Retain MAC mapping validation for legacy callers. The new
    // browser-token-authenticated flow does not treat MAC as identity.
    if let Some(mac) = mac {
        let devices = write_txn
            .open_table(DEVICE_SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;

        match devices.get(mac).map_err(|e| e.to_string())? {
            Some(existing) if existing.value() == session_id => {}
            Some(_) => return Err("Device session changed during coin payment".to_string()),
            None => return Err("Device session mapping not found".to_string()),
        }
    }

    let mut session = {
        let table = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;

        match table.get(session_id).map_err(|e| e.to_string())? {
            Some(value) => {
                serde_json::from_str::<Session>(value.value()).map_err(|e| e.to_string())?
            }
            None => return Err("Session not found".to_string()),
        }
    };

    session.settle(now);
    ensure_customer_for_session(&write_txn, session_id, &mut session, now)?;

    // If this expired session still owns a vendo reservation, it may have
    // durable coin events waiting for acknowledgement. Keep the same session
    // identity while crediting those events so the device's queued event and
    // RESERVATION_DRAINED messages remain bound to the original reservation.
    let has_vendo_reservation = {
        let reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|error| error.to_string())?;
        let mut found = false;
        for entry in reservations.iter().map_err(|error| error.to_string())? {
            let (_, value) = entry.map_err(|error| error.to_string())?;
            let reservation: VendoReservation =
                serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
            if reservation.session_id == session_id {
                found = true;
                break;
            }
        }
        found
    };

    let (result_id, mut result_session, new_browser_token) =
        if session.expired_at.is_some() && !has_vendo_reservation {
            let new_session_id = generate_secure_id()?;
            let browser_token = generate_browser_token()?;
            let token_hash = hash_recovery_token(&browser_token);

            let mut new_session = Session::new(session.name.clone(), session.ip.clone(), now);
            new_session.customer_id = session.customer_id.clone();
            ensure_customer_for_session(&write_txn, &new_session_id, &mut new_session, now)?;
            new_session.add_credit(seconds, now, credit_validity_enabled());

            let old_json = serde_json::to_string(&session).map_err(|e| e.to_string())?;
            let new_json = serde_json::to_string(&new_session).map_err(|e| e.to_string())?;

            {
                let mut sessions = write_txn
                    .open_table(SESSIONS_TABLE)
                    .map_err(|e| e.to_string())?;

                if sessions
                    .get(new_session_id.as_str())
                    .map_err(|e| e.to_string())?
                    .is_some()
                {
                    return Err("Generated session ID already exists".to_string());
                }

                sessions
                    .insert(session_id, old_json.as_str())
                    .map_err(|e| e.to_string())?;

                sessions
                    .insert(new_session_id.as_str(), new_json.as_str())
                    .map_err(|e| e.to_string())?;
            }

            if let Some(mac) = mac {
                let mut devices = write_txn
                    .open_table(DEVICE_SESSIONS_TABLE)
                    .map_err(|e| e.to_string())?;

                devices
                    .insert(mac, new_session_id.as_str())
                    .map_err(|e| e.to_string())?;
            }

            {
                let mut tokens = write_txn
                    .open_table(BROWSER_TOKENS_TABLE)
                    .map_err(|e| e.to_string())?;

                if tokens
                    .get(token_hash.as_str())
                    .map_err(|e| e.to_string())?
                    .is_some()
                {
                    return Err("Generated browser token already exists".to_string());
                }

                tokens
                    .insert(token_hash.as_str(), new_session_id.as_str())
                    .map_err(|e| e.to_string())?;
            }

            (new_session_id, new_session, Some(browser_token))
        } else {
            session.add_credit(seconds, now, credit_validity_enabled());

            let session_json = serde_json::to_string(&session).map_err(|e| e.to_string())?;

            {
                let mut sessions = write_txn
                    .open_table(SESSIONS_TABLE)
                    .map_err(|e| e.to_string())?;

                sessions
                    .insert(session_id, session_json.as_str())
                    .map_err(|e| e.to_string())?;
            }

            (session_id.to_string(), session, None)
        };

    // Coin payments must use the coin-generated recovery voucher. If the
    // session currently points to a redeemed retail voucher, issue a coin
    // recovery voucher and make it current. Existing coin recovery vouchers
    // are reused on later coin payments.
    let has_current_coin_recovery = match result_session.recovery_voucher_code.as_deref() {
        Some(code) => {
            let vouchers = write_txn
                .open_table(VOUCHERS_TABLE)
                .map_err(|e| e.to_string())?;
            match vouchers.get(code).map_err(|e| e.to_string())? {
                Some(value) => {
                    let voucher: Voucher =
                        serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
                    let valid_code_format = code.len() == 7
                        && code
                            .bytes()
                            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
                    valid_code_format
                        && voucher.used
                        && voucher.price == 0.0
                        && voucher.time == 0
                        && voucher.customer_id == result_session.customer_id
                        && voucher.session_id.as_deref() == Some(result_id.as_str())
                }
                None => false,
            }
        }
        None => false,
    };

    // Coin recovery codes are seven lowercase alphanumeric characters, distinct
    // from six-character retail vouchers.
    if !has_current_coin_recovery {
        let customer_id = result_session
            .customer_id
            .clone()
            .ok_or_else(|| "Customer identity is missing for recovery voucher".to_string())?;

        let mut vouchers = write_txn
            .open_table(VOUCHERS_TABLE)
            .map_err(|e| e.to_string())?;

        // Carry the current voucher's device limit into the coin recovery
        // credential. Coin payments replace the recovery code, not the
        // session's device authorization policy.
        let inherited_max_devices = match result_session.recovery_voucher_code.as_deref() {
            Some(current_code) => match vouchers
                .get(current_code)
                .map_err(|e| e.to_string())?
            {
                Some(value) => {
                    let current_voucher: Voucher =
                        serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
                    if current_voucher.session_id.as_deref() == Some(result_id.as_str()) {
                        current_voucher.max_devices.max(1)
                    } else {
                        1
                    }
                }
                None => 1,
            },
            None => 1,
        };

        let mut recovery_code = None;
        for _ in 0..100 {
            let code = generate_coin_recovery_code()?;

            if vouchers
                .get(code.as_str())
                .map_err(|e| e.to_string())?
                .is_none()
            {
                recovery_code = Some(code);
                break;
            }
        }

        let code = recovery_code
            .ok_or_else(|| "Could not generate a unique recovery voucher".to_string())?;
        let voucher = Voucher {
            code: code.clone(),
            price: 0.0,
            time: 0,
            used: true,
            max_devices: inherited_max_devices,
            customer_id: Some(customer_id),
            pdf_download_count: 0,
            created_at: Some(now),
            session_id: Some(result_id.clone()),
            redeemed_at: Some(now),
            voucher_reference: Some(format!("VCHREF-{}", &generate_secure_id()?[..16])),
        };
        let voucher_json = serde_json::to_string(&voucher).map_err(|e| e.to_string())?;
        vouchers
            .insert(code.as_str(), voucher_json.as_str())
            .map_err(|e| e.to_string())?;

        result_session.recovery_voucher_code = Some(code);
        if result_session.session_voucher_reference.is_none() {
            result_session.session_voucher_reference =
                Some(format!("VREF-{}", &generate_secure_id()?[..16]));
        }
        drop(vouchers);

        // Persist the code on the session so later coin payments and reconnects
        // return the same recovery credential instead of generating another.
        let session_json = serde_json::to_string(&result_session).map_err(|e| e.to_string())?;
        let mut sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;
        sessions
            .insert(result_id.as_str(), session_json.as_str())
            .map_err(|e| e.to_string())?;
    }

    if let Some(amount) = sale_amount {
        let local_time = now + 8 * 3600;
        let day = (local_time / 86400) as u32;

        let mut sales = write_txn
            .open_table(SALES_TABLE)
            .map_err(|e| e.to_string())?;

        let current_total = sales
            .get(day)
            .map_err(|e| e.to_string())?
            .map(|v| v.value())
            .unwrap_or(0);

        sales
            .insert(day, current_total.saturating_add(amount))
            .map_err(|e| e.to_string())?;
    }

    Ok((result_id, result_session, new_browser_token))
}
/// Atomically records and credits one vendo payment event using a legacy
/// MAC mapping. Retained for existing callers.
pub fn credit_vendo_payment(
    session_id: &str,
    mac: &str,
    seconds: u64,
    event: VendoPaymentEvent,
) -> Result<VendoPaymentResult, String> {
    credit_vendo_payment_internal(session_id, Some(mac), seconds, event)
}

/// Credits a payment for a browser-token-authenticated customer session.
/// The active reservation binds the vendo to the session; MAC is not used
/// as a customer identity or authorization factor.
pub fn credit_vendo_payment_for_session(
    session_id: &str,
    seconds: u64,
    event: VendoPaymentEvent,
) -> Result<VendoPaymentResult, String> {
    credit_vendo_payment_internal(session_id, None, seconds, event)
}

fn credit_vendo_payment_internal(
    session_id: &str,
    mac: Option<&str>,
    seconds: u64,
    event: VendoPaymentEvent,
) -> Result<VendoPaymentResult, String> {
    if event.vendo_id.trim().is_empty()
        || event.vendo_id.len() > 128
        || event.vendo_id.chars().any(|c| c.is_control())
    {
        return Err("Invalid vendo ID".to_string());
    }

    if event.event_id.trim().is_empty()
        || event.event_id.len() > 128
        || event.event_id.chars().any(|c| c.is_control())
    {
        return Err("Invalid payment event ID".to_string());
    }

    if event.sequence == 0 {
        return Err("Payment sequence must be greater than zero".to_string());
    }

    if event.amount == 0 || event.pulse_count == 0 || seconds == 0 {
        return Err(
            "Payment amount, pulse count, and credited time must be greater than zero".to_string(),
        );
    }

    let db = get_db();
    let write_txn = db.begin_write().map_err(|e| e.to_string())?;

    // Confirm that this vendo exists. Administrative enabled status is
    // intentionally not checked: an existing reservation may finish.
    {
        let vendos = write_txn
            .open_table(VENDOS_TABLE)
            .map_err(|e| e.to_string())?;

        let vendo: Vendo = match vendos
            .get(event.vendo_id.as_str())
            .map_err(|e| e.to_string())?
        {
            Some(value) => serde_json::from_str(value.value()).map_err(|e| e.to_string())?,
            None => return Err("Vendo not found".to_string()),
        };

        if vendo.vendo_id != event.vendo_id {
            return Err("Vendo record ID mismatch".to_string());
        }
    }

    // Length-prefix the vendo ID to avoid ambiguous composite keys.
    let transaction_key = format!(
        "{}:{}{}",
        event.vendo_id.len(),
        event.vendo_id,
        event.event_id
    );

    let event_fingerprint = vendo_payment_fingerprint(&event)?;

    // Check the retained detailed-payment index first. The latest-event
    // sequence marker below provides replay recognition after this row expires.
    {
        let dedup = write_txn
            .open_table(VENDO_PAYMENT_DEDUP_TABLE)
            .map_err(|e| e.to_string())?;

        if let Some(value) = dedup
            .get(transaction_key.as_str())
            .map_err(|e| e.to_string())?
        {
            if value.value() == event_fingerprint.as_str() {
                return Ok(VendoPaymentResult::Duplicate {
                    original_event_id: event.event_id.clone(),
                });
            }

            return Err("Payment event ID was reused with different payment details".to_string());
        }
    }

    // Check legacy detailed records too until their fingerprints have been
    // backfilled into the permanent index.
    {
        let transactions = write_txn
            .open_table(VENDO_TRANSACTIONS_TABLE)
            .map_err(|e| e.to_string())?;

        if let Some(value) = transactions
            .get(transaction_key.as_str())
            .map_err(|e| e.to_string())?
        {
            let existing: VendoTransaction =
                serde_json::from_str(value.value()).map_err(|e| e.to_string())?;

            if existing.vendo_id == event.vendo_id
                && existing.event_id == event.event_id
                && existing.sequence == event.sequence
                && existing.amount == event.amount
                && existing.pulse_count == event.pulse_count
                && existing.device_timestamp == event.device_timestamp
            {
                return Ok(VendoPaymentResult::Duplicate {
                    original_event_id: existing.event_id,
                });
            }

            return Err("Payment event ID was reused with different payment details".to_string());
        }
    }

    // The latest sequence record retains a compact replay fingerprint even
    // after 120-day transaction details and dedup rows are pruned. Firmware
    // sends one durable pending event at a time, so the latest accepted event
    // is the only event that can be retried without a later sequence being sent.
    {
        let sequences = write_txn
            .open_table(VENDO_SEQUENCES_TABLE)
            .map_err(|e| e.to_string())?;

        if let Some(value) = sequences
            .get(event.vendo_id.as_str())
            .map_err(|e| e.to_string())?
        {
            let previous: VendoSequence =
                serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
            if previous.vendo_id != event.vendo_id {
                return Err("Vendo sequence record ID mismatch".to_string());
            }

            if event.sequence == previous.sequence && event.event_id == previous.event_id {
                if !previous.event_fingerprint.is_empty()
                    && previous.event_fingerprint != event_fingerprint
                {
                    return Err(
                        "Payment event ID was reused with different payment details".to_string()
                    );
                }
                return Ok(VendoPaymentResult::Duplicate {
                    original_event_id: previous.event_id,
                });
            }

            let expected_sequence = previous
                .sequence
                .checked_add(1)
                .ok_or_else(|| "Vendo sequence number exhausted".to_string())?;
            if event.sequence != expected_sequence {
                return Err(format!(
                    "Invalid payment sequence: expected {}, received {}",
                    expected_sequence, event.sequence
                ));
            }
        } else if event.sequence != 1 {
            return Err(format!(
                "Invalid payment sequence: expected 1, received {}",
                event.sequence
            ));
        }
    }

    // The payment must belong to the vendo currently reserved by this session.
    {
        let reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|e| e.to_string())?;

        let reservation: VendoReservation = match reservations
            .get(event.vendo_id.as_str())
            .map_err(|e| e.to_string())?
        {
            Some(value) => serde_json::from_str(value.value()).map_err(|e| e.to_string())?,
            None => return Err("Vendo has no active reservation".to_string()),
        };

        if reservation.vendo_id != event.vendo_id || reservation.session_id != session_id {
            return Err("Vendo reservation does not belong to this session".to_string());
        }
    }

    // Credit the existing or replacement session using the shared helper.
    // Any later failure rolls back these changes with the same transaction.
    let (credited_session_id, credited_session, browser_token) =
        credit_session_for_payment_in_transaction(
            &write_txn,
            session_id,
            mac,
            seconds,
            Some(event.amount),
        )?;

    let received_at = current_timestamp();

    let transaction = VendoTransaction {
        vendo_id: event.vendo_id.clone(),
        event_id: event.event_id.clone(),
        sequence: event.sequence,
        amount: event.amount,
        pulse_count: event.pulse_count,
        device_timestamp: event.device_timestamp,
        received_at,
        status: "credited".to_string(),
    };

    let transaction_json = serde_json::to_string(&transaction).map_err(|e| e.to_string())?;

    {
        let mut transactions = write_txn
            .open_table(VENDO_TRANSACTIONS_TABLE)
            .map_err(|e| e.to_string())?;

        transactions
            .insert(transaction_key.as_str(), transaction_json.as_str())
            .map_err(|e| e.to_string())?;
    }

    {
        let mut dedup = write_txn
            .open_table(VENDO_PAYMENT_DEDUP_TABLE)
            .map_err(|e| e.to_string())?;

        dedup
            .insert(transaction_key.as_str(), event_fingerprint.as_str())
            .map_err(|e| e.to_string())?;
    }

    let sequence_record = VendoSequence {
        vendo_id: event.vendo_id.clone(),
        sequence: event.sequence,
        event_id: event.event_id.clone(),
        received_at,
        event_fingerprint: event_fingerprint.clone(),
    };

    let sequence_json = serde_json::to_string(&sequence_record).map_err(|e| e.to_string())?;

    {
        let mut sequences = write_txn
            .open_table(VENDO_SEQUENCES_TABLE)
            .map_err(|e| e.to_string())?;

        sequences
            .insert(event.vendo_id.as_str(), sequence_json.as_str())
            .map_err(|e| e.to_string())?;
    }

    // Session credit, daily sales, transaction, and sequence commit together.
    // Keep the reservation so this customer can continue using the same vendo
    // for additional coin payments. It is released when the customer leaves
    // the payment flow or the session expires.
    write_txn.commit().map_err(|e| e.to_string())?;
    crate::utils::system_logs::log_event(
        "Info",
        "Coin payments",
        "Payment credited",
        "vendo_payment",
        "Success",
        "Coin payment was received and credited to a customer session",
        Some(&format!(
            "vendo_id={}; transaction_id={}; amount={}; sequence={}; session_id={}; credited_seconds={}",
            event.vendo_id,
            event.event_id,
            event.amount,
            event.sequence,
            credited_session_id,
            seconds
        )),
    );

    Ok(VendoPaymentResult::Credited {
        session_id: credited_session_id,
        session: credited_session,
        browser_token,
    })
}

/// Convert inserted amount to time in seconds using the rates table.
pub fn convert_amount_to_time(amount: u32) -> u32 {
    let db = get_db();

    let read_txn = match db.begin_read() {
        Ok(txn) => txn,
        Err(_) => return 0,
    };

    let table = match read_txn.open_table(RATES_TABLE) {
        Ok(table) => table,
        Err(_) => return 0,
    };

    let iter = match table.iter() {
        Ok(iter) => iter,
        Err(_) => return 0,
    };

    let mut rates = Vec::new();

    for item in iter {
        let (_key, value) = match item {
            Ok(entry) => entry,
            Err(_) => return 0,
        };

        let rate = match serde_json::from_str::<Rate>(value.value()) {
            Ok(rate) => rate,
            Err(_) => continue,
        };

        if rate.price.is_finite() && rate.price > 0.0 && rate.time > 0 {
            rates.push(rate);
        }
    }

    rates.sort_by(|a, b| {
        b.price
            .partial_cmp(&a.price)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut remaining = amount as f64;
    let mut total_seconds = 0u32;

    for rate in rates {
        let count = (remaining / rate.price).floor() as u32;

        if count > 0 {
            total_seconds = total_seconds.saturating_add(count.saturating_mul(rate.time));

            remaining -= (count as f64) * rate.price;
        }
    }

    total_seconds
}
/// Legacy helper retained until all existing routes are migrated.
pub fn add_time_to_user(mac: &str, seconds: u32) -> Result<User, String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|e| e.to_string())?;

    let mut user = {
        let table = write_txn
            .open_table(USERS_TABLE)
            .map_err(|e| e.to_string())?;

        match table.get(mac).map_err(|e| e.to_string())? {
            Some(value) => {
                serde_json::from_str::<User>(value.value()).map_err(|e| e.to_string())?
            }
            None => return Err("User not found".to_string()),
        }
    };

    let now = current_timestamp() as u32;
    if user.expires_on < now {
        user.expires_on = now;
    }
    user.expires_on = user.expires_on.saturating_add(seconds);

    let json = serde_json::to_string(&user).map_err(|e| e.to_string())?;
    {
        let mut table = write_txn
            .open_table(USERS_TABLE)
            .map_err(|e| e.to_string())?;
        table
            .insert(mac, json.as_str())
            .map_err(|e| e.to_string())?;
    }

    write_txn.commit().map_err(|e| e.to_string())?;
    Ok(user)
}

pub fn record_sale(amount: u32) {
    let now = current_timestamp();
    let local_time = now + 8 * 3600;
    let day = (local_time / 86400) as u32;

    let db = get_db();
    if let Ok(write_txn) = db.begin_write() {
        if let Ok(mut table) = write_txn.open_table(SALES_TABLE) {
            let current_total = match table.get(day) {
                Ok(Some(v)) => v.value(),
                _ => 0,
            };
            let _ = table.insert(day, current_total.saturating_add(amount));
        }
        let _ = write_txn.commit();
    }
}

fn default_rate_max_users() -> u64 {
    1
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Rate {
    pub price: f64,
    pub time: u32,
    #[serde(default = "default_rate_max_users")]
    pub max_users: u64,
}

fn default_voucher_max_devices() -> u64 {
    1
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Voucher {
    pub code: String,
    pub price: f64,
    pub time: u32,
    pub used: bool,
    /// Maximum distinct logical customer devices allowed in this voucher session.
    /// Multiple browser keys may map to one logical device; legacy records default to one.
    #[serde(default = "default_voucher_max_devices")]
    pub max_devices: u64,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(default)]
    pub pdf_download_count: u32,
    #[serde(default)]
    pub created_at: Option<u64>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub redeemed_at: Option<u64>,
    #[serde(default)]
    pub voucher_reference: Option<String>,
}

/// Redeem a voucher once, or recover the session linked to an already-used voucher.
/// Voucher crediting and voucher association are committed in one transaction.
/// Redeem an unused voucher for the session authenticated by its browser token,
/// or recover an existing session with its current used voucher while the session
/// still has credit. Recovery is permitted only after the configured disconnect
/// grace period has elapsed. A matching original device association is required
/// for used-voucher recovery.
pub fn redeem_voucher_for_customer_session(
    code: &str,
    browser_token: Option<&str>,
    device_mac: Option<&str>,
) -> Result<(String, Session, bool, Option<String>), String> {
    let db = get_db();
    let write_txn = db.begin_write().map_err(|error| error.to_string())?;
    let now = current_timestamp();

    let mut voucher: Voucher = {
        let vouchers = write_txn
            .open_table(VOUCHERS_TABLE)
            .map_err(|error| error.to_string())?;
        let value = vouchers
            .get(code)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "Voucher not found".to_string())?;
        serde_json::from_str(value.value()).map_err(|error| error.to_string())?
    };

    if voucher.used {
        if voucher.voucher_reference.is_none() {
            voucher.voucher_reference = Some(format!("VCHREF-{}", &generate_secure_id()?[..16]));
        }

        let session_id = voucher
            .session_id
            .clone()
            .ok_or_else(|| "Used voucher has no registered session".to_string())?;

        // Prefer the browser token already bound to this session. The original
        // customer browser retains this token between reconnects.
        // Do not rotate or revoke it during recovery: the same device must be
        // able to reuse this original recovery code after a later disconnect.
        let mut recovery_logical_device_id: Option<String> = None;
        let new_browser_token = if let Some(token) = browser_token {
            let token = token.trim();
            if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err("A valid browser token is required".to_string());
            }
            let token_hash = hash_recovery_token(token);
            let token_session = {
                let tokens = write_txn
                    .open_table(BROWSER_TOKENS_TABLE)
                    .map_err(|error| error.to_string())?;
                tokens
                    .get(token_hash.as_str())
                    .map_err(|error| error.to_string())?
                    .map(|value| value.value().to_string())
            };
            match token_session.as_deref() {
                Some(associated) if associated == session_id => {
                    let key_hash =
                        crate::utils::customer_identity::registered_device_key_for_browser_token_in_transaction(
                            &write_txn,
                            &session_id,
                            token,
                        )?;
                    if voucher.max_devices > 1 && key_hash.is_none() {
                        return Err("Reconnect using a registered device identity for this multi-device voucher".to_string());
                    }
                    if let Some(key_hash) = key_hash {
                        recovery_logical_device_id =
                            crate::utils::customer_identity::logical_device_identity_for_key_in_transaction(
                                &write_txn,
                                &session_id,
                                &key_hash,
                            )?;
                    }
                    Some(token.to_string())
                }
                Some(_) => {
                    return Err(
                        "Voucher recovery is only available from the originally registered device"
                            .to_string(),
                    );
                }
                None => return Err("Browser token is not recognized".to_string()),
            }
        } else {
            // Compatibility fallback for older clients without a retained
            // browser token: verify the original device association server-side.
            let normalized_mac = device_mac
                .map(|mac| mac.trim().to_ascii_lowercase())
                .filter(|mac| valid_mac_address(mac))
                .ok_or_else(|| "Original device association could not be verified".to_string())?;

            let associated_session = {
                let devices = write_txn
                    .open_table(DEVICE_SESSIONS_TABLE)
                    .map_err(|error| error.to_string())?;
                devices
                    .get(normalized_mac.as_str())
                    .map_err(|error| error.to_string())?
                    .map(|value| value.value().to_string())
            };
            let registered_key_hash =
                crate::utils::customer_identity::registered_device_key_for_mac_in_transaction(
                    &write_txn,
                    &session_id,
                    &normalized_mac,
                )?;
            match associated_session.as_deref() {
                Some(associated) if associated != session_id => {
                    return Err(
                        "Voucher recovery is only available from the originally registered device"
                            .to_string(),
                    );
                }
                None if voucher.max_devices <= 1 => {
                    return Err(
                        "Voucher recovery is only available from the originally registered device"
                            .to_string(),
                    );
                }
                _ => {}
            }
            if voucher.max_devices > 1 && registered_key_hash.is_none() {
                return Err(
                    "Voucher recovery is only available from a registered device identity"
                        .to_string(),
                );
            }
            if let Some(key_hash) = registered_key_hash.as_deref() {
                recovery_logical_device_id =
                    crate::utils::customer_identity::logical_device_identity_for_key_in_transaction(
                        &write_txn,
                        &session_id,
                        key_hash,
                    )?;
            }

            let token = generate_browser_token()?;
            let token_hash = hash_recovery_token(&token);
            {
                let mut tokens = write_txn
                    .open_table(BROWSER_TOKENS_TABLE)
                    .map_err(|error| error.to_string())?;
                tokens
                    .insert(token_hash.as_str(), session_id.as_str())
                    .map_err(|error| error.to_string())?;
            }
            if let Some(key_hash) = registered_key_hash {
                let mut mappings = write_txn
                    .open_table(crate::utils::customer_identity::CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
                    .map_err(|error| error.to_string())?;
                mappings
                    .insert(token_hash.as_str(), key_hash.as_str())
                    .map_err(|error| error.to_string())?;
            }
            Some(token)
        };

        let mut session = {
            let sessions = write_txn
                .open_table(SESSIONS_TABLE)
                .map_err(|error| error.to_string())?;
            let value = sessions
                .get(session_id.as_str())
                .map_err(|error| error.to_string())?
                .ok_or_else(|| "Original voucher session not found".to_string())?;
            serde_json::from_str::<Session>(value.value()).map_err(|error| error.to_string())?
        };

        ensure_customer_for_session(&write_txn, &session_id, &mut session, now)?;
        let voucher_customer_id = voucher
            .customer_id
            .as_deref()
            .ok_or_else(|| "Used voucher has no registered customer identity".to_string())?;
        if session.customer_id.as_deref() != Some(voucher_customer_id) {
            return Err("Voucher belongs to a different customer".to_string());
        }

        // Only the most recently issued/redeemed recovery voucher remains
        // valid. Older voucher records stay in the database for audit history
        // but cannot transfer this customer's session.
        if session.recovery_voucher_code.as_deref() != Some(code) {
            return Err("Voucher is no longer the current recovery credential".to_string());
        }

        session.settle(now);
        if session.expired_at.is_some() || session.remaining_seconds == 0 {
            return Err("Voucher session expired".to_string());
        }

        if voucher.max_devices > 1 {
            let logical_device_id = recovery_logical_device_id
                .as_deref()
                .ok_or_else(|| "Registered device identity could not be verified".to_string())?;
            if crate::utils::wifi_monitor::is_device_active(&session_id, logical_device_id) {
                return Err("This registered device is already connected".to_string());
            }
            // The seven-minute grace governs shared-session auto-pause, not
            // whether an individually recognized phone may reconnect.
        } else {
            if session.wifi_connected || session.disconnected_at.is_none() {
                return Err("Voucher recovery requires a disconnected session".to_string());
            }
            if !session_recovery_grace_elapsed(&session, now) {
                return Err("Voucher recovery grace period has not elapsed".to_string());
            }
        }

        // Recovery never adds credit. If the shared session was paused
        // after every phone disconnected, resume only the existing remaining
        // balance after the registered device has been verified.
        if session.paused {
            session.set_paused(false, now);
        }
        session.set_wifi_connected(true, now);

        // Preserve existing browser tokens and registered device keys.
        // They identify this customer device and allow repeated recovery with
        // the same original recovery code after a future disconnect.

        // Keep the credential used for this recovery as the session's
        // displayed recovery voucher, including for sessions created before
        // the persistent field was introduced.
        session.recovery_voucher_code = Some(code.to_string());
        if session.session_voucher_reference.is_none() {
            session.session_voucher_reference =
                Some(format!("VREF-{}", &generate_secure_id()?[..16]));
        }
        let session_json = serde_json::to_string(&session).map_err(|error| error.to_string())?;
        {
            let mut sessions = write_txn
                .open_table(SESSIONS_TABLE)
                .map_err(|error| error.to_string())?;
            sessions
                .insert(session_id.as_str(), session_json.as_str())
                .map_err(|error| error.to_string())?;
        }

        let voucher_json = serde_json::to_string(&voucher).map_err(|error| error.to_string())?;
        {
            let mut vouchers = write_txn
                .open_table(VOUCHERS_TABLE)
                .map_err(|error| error.to_string())?;
            vouchers
                .insert(code, voucher_json.as_str())
                .map_err(|error| error.to_string())?;
        }
        write_txn.commit().map_err(|error| error.to_string())?;
        return Ok((session_id, session, false, new_browser_token));
    }

    // An unused voucher is claimed only by the browser token already bound
    // to the customer session. A MAC address cannot claim or select a session.
    let browser_token =
        browser_token.ok_or_else(|| "A valid browser token is required".to_string())?;
    if browser_token.len() != 64 || !browser_token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("A valid browser token is required".to_string());
    }
    let token_hash = hash_recovery_token(browser_token);
    let session_id = {
        let tokens = write_txn
            .open_table(BROWSER_TOKENS_TABLE)
            .map_err(|error| error.to_string())?;
        tokens
            .get(token_hash.as_str())
            .map_err(|error| error.to_string())?
            .map(|value| value.value().to_string())
            .ok_or_else(|| "Browser token is not recognized".to_string())?
    };

    let mut session = {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        let value = sessions
            .get(session_id.as_str())
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "Customer session not found".to_string())?;
        serde_json::from_str::<Session>(value.value()).map_err(|error| error.to_string())?
    };

    session.settle(now);
    ensure_customer_for_session(&write_txn, &session_id, &mut session, now)?;

    let (credited_session_id, mut credited_session, new_browser_token) = if session
        .expired_at
        .is_some()
    {
        let new_session_id = generate_secure_id()?;
        let new_browser_token = generate_browser_token()?;
        let new_token_hash = hash_recovery_token(&new_browser_token);

        let mut new_session = Session::new(session.name.clone(), session.ip.clone(), now);
        new_session.customer_id = session.customer_id.clone();
        ensure_customer_for_session(&write_txn, &new_session_id, &mut new_session, now)?;
        new_session.add_credit(voucher.time as u64, now, credit_validity_enabled());

        // A replacement session invalidates all old browser and device keys.
        crate::utils::customer_identity::revoke_customer_credentials_in_transaction(
            &write_txn,
            &session_id,
        )?;

        let old_json = serde_json::to_string(&session).map_err(|error| error.to_string())?;
        let new_json = serde_json::to_string(&new_session).map_err(|error| error.to_string())?;
        {
            let mut sessions = write_txn
                .open_table(SESSIONS_TABLE)
                .map_err(|error| error.to_string())?;
            sessions
                .insert(session_id.as_str(), old_json.as_str())
                .map_err(|error| error.to_string())?;
            sessions
                .insert(new_session_id.as_str(), new_json.as_str())
                .map_err(|error| error.to_string())?;
        }

        {
            let mut tokens = write_txn
                .open_table(BROWSER_TOKENS_TABLE)
                .map_err(|error| error.to_string())?;
            tokens
                .insert(new_token_hash.as_str(), new_session_id.as_str())
                .map_err(|error| error.to_string())?;
        }

        // Preserve the original device association when an expired
        // session is replaced by a newly credited session.
        {
            let mut devices = write_txn
                .open_table(DEVICE_SESSIONS_TABLE)
                .map_err(|error| error.to_string())?;
            let matching_macs = devices
                .iter()
                .map_err(|error| error.to_string())?
                .map(|entry| {
                    let (key, value) = entry.map_err(|error| error.to_string())?;
                    Ok(if value.value() == session_id {
                        Some(key.value().to_string())
                    } else {
                        None
                    })
                })
                .collect::<Result<Vec<_>, String>>()?
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            for mac in matching_macs {
                devices
                    .insert(mac.as_str(), new_session_id.as_str())
                    .map_err(|error| error.to_string())?;
            }
        }

        // Move an existing coin-vendo reservation with the customer's
        // session identity; it is not tied to a physical MAC address.
        let matching_reservations = {
            let reservations = write_txn
                .open_table(VENDO_RESERVATIONS_TABLE)
                .map_err(|error| error.to_string())?;
            reservations
                .iter()
                .map_err(|error| error.to_string())?
                .map(|entry| {
                    let (key, value) = entry.map_err(|error| error.to_string())?;
                    let reservation: VendoReservation =
                        serde_json::from_str(value.value()).map_err(|error| error.to_string())?;
                    Ok(if reservation.session_id == session_id {
                        Some((key.value().to_string(), reservation))
                    } else {
                        None
                    })
                })
                .collect::<Result<Vec<_>, String>>()?
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
        };
        {
            let mut reservations = write_txn
                .open_table(VENDO_RESERVATIONS_TABLE)
                .map_err(|error| error.to_string())?;
            for (vendo_id, mut reservation) in matching_reservations {
                reservation.session_id = new_session_id.clone();
                let reservation_json =
                    serde_json::to_string(&reservation).map_err(|error| error.to_string())?;
                reservations
                    .insert(vendo_id.as_str(), reservation_json.as_str())
                    .map_err(|error| error.to_string())?;
            }
        }

        (new_session_id, new_session, Some(new_browser_token))
    } else {
        session.add_credit(voucher.time as u64, now, credit_validity_enabled());

        let session_json = serde_json::to_string(&session).map_err(|error| error.to_string())?;
        {
            let mut sessions = write_txn
                .open_table(SESSIONS_TABLE)
                .map_err(|error| error.to_string())?;
            sessions
                .insert(session_id.as_str(), session_json.as_str())
                .map_err(|error| error.to_string())?;
        }

        (session_id.clone(), session, None)
    };

    // The redeemed voucher itself is the customer's recovery credential.
    // This also prevents a later coin payment from generating a second code.
    credited_session.recovery_voucher_code = Some(code.to_string());
    if credited_session.session_voucher_reference.is_none() {
        credited_session.session_voucher_reference =
            Some(format!("VREF-{}", &generate_secure_id()?[..16]));
    }
    let credited_session_json =
        serde_json::to_string(&credited_session).map_err(|error| error.to_string())?;
    {
        let mut sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|error| error.to_string())?;
        sessions
            .insert(credited_session_id.as_str(), credited_session_json.as_str())
            .map_err(|error| error.to_string())?;
    }

    voucher.used = true;
    voucher.customer_id = credited_session.customer_id.clone();
    voucher.session_id = Some(credited_session_id.clone());
    voucher.redeemed_at = Some(now);
    if voucher.voucher_reference.is_none() {
        voucher.voucher_reference = Some(format!("VCHREF-{}", &generate_secure_id()?[..16]));
    }

    let voucher_json = serde_json::to_string(&voucher).map_err(|error| error.to_string())?;
    {
        let mut vouchers = write_txn
            .open_table(VOUCHERS_TABLE)
            .map_err(|error| error.to_string())?;
        vouchers
            .insert(code, voucher_json.as_str())
            .map_err(|error| error.to_string())?;
    }

    write_txn.commit().map_err(|error| error.to_string())?;

    Ok((
        credited_session_id,
        credited_session,
        true,
        new_browser_token,
    ))
}

#[cfg(test)]
mod session_logic_tests {
    use super::*;

    fn backdate_disconnect_grace(session_id: &str) {
        let now = current_timestamp();
        let mut session = get_session(session_id).unwrap().unwrap();
        session.disconnected_at = Some(now.saturating_sub(configured_wifi_grace_seconds()));
        let encoded = serde_json::to_string(&session).unwrap();
        let txn = get_db().begin_write().unwrap();
        {
            let mut sessions = txn.open_table(SESSIONS_TABLE).unwrap();
            sessions.insert(session_id, encoded.as_str()).unwrap();
        }
        txn.commit().unwrap();
    }

    #[test]
    fn multi_device_mac_voucher_recovery_reuses_registered_logical_device_without_credit() {
        use crate::utils::customer_identity::CUSTOMER_DEVICE_KEYS_TABLE;
        use crate::utils::wifi_monitor::set_device_recovery_state_for_test;

        init_test_db_once();
        let now = current_timestamp();
        let session_id = generate_secure_id().unwrap();
        let browser_token = generate_browser_token().unwrap();
        let voucher_code = generate_secure_id().unwrap()[..6].to_ascii_lowercase();
        let mac_id = generate_secure_id().unwrap();
        let mac = format!(
            "02:00:00:{}:{}:{}",
            &mac_id[0..2],
            &mac_id[2..4],
            &mac_id[4..6],
        );
        let logical_device_id = "logical-device-multi-recovery";
        let public_key = "11".repeat(32);
        let key_hash = hash_recovery_token(&public_key);

        let mut session = Session::new(
            "Multi-device MAC recovery".to_string(),
            "192.0.2.121".to_string(),
            now,
        );
        session.remaining_seconds = 900;
        session.last_accounted_at = now;
        session.recovery_voucher_code = Some(voucher_code.clone());
        create_session_without_device(&session_id, &session, &browser_token).unwrap();
        let customer_id = get_session(&session_id)
            .unwrap()
            .unwrap()
            .customer_id
            .expect("created customer session must have a customer ID");

        let voucher = Voucher {
            code: voucher_code.clone(),
            price: 20.0,
            time: 900,
            used: true,
            max_devices: 2,
            customer_id: Some(customer_id),
            pdf_download_count: 0,
            created_at: Some(now),
            session_id: Some(session_id.clone()),
            redeemed_at: Some(now),
            voucher_reference: None,
        };
        let voucher_json = serde_json::to_string(&voucher).unwrap();
        let key_json = serde_json::json!({
            "key_hash": key_hash.as_str(),
            "session_id": session_id.as_str(),
            "public_key": public_key.as_str(),
            "created_at": now,
            "revoked_at": null,
            "last_ip": "192.0.2.121",
            "last_mac": mac.as_str(),
            "logical_device_id": logical_device_id
        })
        .to_string();
        {
            let txn = get_db().begin_write().unwrap();
            txn.open_table(VOUCHERS_TABLE)
                .unwrap()
                .insert(voucher_code.as_str(), voucher_json.as_str())
                .unwrap();
            txn.open_table(DEVICE_SESSIONS_TABLE)
                .unwrap()
                .insert(mac.as_str(), session_id.as_str())
                .unwrap();
            txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE)
                .unwrap()
                .insert(key_hash.as_str(), key_json.as_str())
                .unwrap();
            txn.commit().unwrap();
        }

        set_device_recovery_state_for_test(
            &session_id,
            logical_device_id,
            false,
            Some(now.saturating_sub(configured_wifi_grace_seconds())),
        );
        let (recovered_id, recovered, credited, new_token) =
            redeem_voucher_for_customer_session(&voucher_code, None, Some(mac.as_str())).unwrap();
        assert_eq!(recovered_id, session_id);
        assert!(!credited, "used-voucher recovery must not add credit");
        assert!(recovered.wifi_connected);
        assert!(recovered.remaining_seconds <= 900);
        let new_token = new_token.expect("MAC recovery must issue a browser token");
        assert_eq!(
            find_session_by_browser_token(&new_token).unwrap(),
            Some(session_id.clone())
        );

        // Simulate a later disconnect of the same logical device and recover
        // again with the original voucher and unchanged MAC.
        let before_repeat = recovered.remaining_seconds;
        set_device_recovery_state_for_test(
            &session_id,
            logical_device_id,
            false,
            Some(current_timestamp().saturating_sub(configured_wifi_grace_seconds())),
        );
        let (repeated_id, repeated, repeated_credit, _) =
            redeem_voucher_for_customer_session(&voucher_code, None, Some(mac.as_str())).unwrap();
        assert_eq!(repeated_id, session_id);
        assert!(!repeated_credit);
        assert!(repeated.wifi_connected);
        assert!(
            repeated.remaining_seconds <= before_repeat,
            "repeated recovery must never increase the customer's remaining credit"
        );
    }

    #[test]
    fn vendo_ip_range_accepts_default_pool_and_rejects_outside_subnet() {
        let default_range = VendoIpRange::default();
        assert!(validate_vendo_ip_range(&default_range).is_ok());
        assert!(
            validate_vendo_ip_range(&VendoIpRange {
                start_ip: "10.41.0.10".into(),
                end_ip: "10.41.0.20".into(),
            })
            .is_err()
        );
        assert!(
            validate_vendo_ip_range(&VendoIpRange {
                start_ip: "10.40.0.1".into(),
                end_ip: "10.40.0.20".into(),
            })
            .is_err()
        );
    }

    #[test]
    fn legacy_vendo_records_deserialize_without_physical_network_fields() {
        let legacy = r#"{"vendo_id":"legacy-vendo","name":"Legacy","enabled":true,"created_at":1}"#;
        let vendo: Vendo = serde_json::from_str(legacy).expect("legacy Vendo should deserialize");
        assert_eq!(vendo.physical_mac, None);
        assert_eq!(vendo.static_ip, None);
    }

    #[test]
    fn credit_validity_formula_has_one_day_minimum_and_one_point_five_multiplier() {
        let now = 1_000;
        assert_eq!(credit_validity_expiry(1_800, now, true), Some(now + 86_400));
        assert_eq!(
            credit_validity_expiry(86_400, now, true),
            Some(now + 129_600)
        );
        assert_eq!(
            credit_validity_expiry(2_592_000, now, true),
            Some(now + 3_888_000)
        );
        assert_eq!(credit_validity_expiry(1, now, false), None);
    }

    #[test]
    fn expiring_one_credit_preserves_other_credit() {
        let now = 100_000;
        let mut session = Session::new("Credit test".into(), "127.0.0.1".into(), now);
        session.paused = true;
        session.add_credit(3_600, now, true);
        session.add_credit(7_200, now + 1, true);
        let deadline = session.credits[0].expires_at.unwrap();
        session.settle(deadline);
        assert_eq!(session.remaining_seconds, 7_200);
        assert_eq!(session.credits.len(), 1);
    }

    #[test]
    fn credit_consumption_uses_earliest_expiry_first() {
        let now = 200_000;
        let mut session = Session::new("Credit order".into(), "127.0.0.1".into(), now);
        session.add_credit(3_600, now, true);
        session.add_credit(7_200, now + 1, true);
        session.settle(now + 1_800);
        assert_eq!(session.remaining_seconds, 9_000);
        assert_eq!(session.credits[0].remaining_seconds, 1_800);
        assert_eq!(session.credits[1].remaining_seconds, 7_200);
    }

    #[test]
    fn test_wifi_disconnect_grace_charges_only_seven_minutes() {
        let start = 10_000;
        let mut session = Session::new("Grace Test".into(), "127.0.0.1".into(), start);
        session.remaining_seconds = 1_000;

        // The gateway monitor starts the disconnect grace window after its
        // separate no-traffic detection delay.
        session.set_wifi_connected(false, start);
        assert!(!session.wifi_connected);
        assert_eq!(session.disconnected_at, Some(start));

        // Time continues to count down during the first 419 seconds.
        session.settle(start + WIFI_GRACE_SECONDS - 1);
        assert_eq!(session.remaining_seconds, 1_000 - (WIFI_GRACE_SECONDS - 1));

        // Once seven minutes have elapsed, the countdown stops.
        session.settle(start + WIFI_GRACE_SECONDS + 300);
        assert_eq!(session.remaining_seconds, 1_000 - WIFI_GRACE_SECONDS);

        // Additional disconnected time must not consume more session credit.
        session.settle(start + WIFI_GRACE_SECONDS + 900);
        assert_eq!(session.remaining_seconds, 1_000 - WIFI_GRACE_SECONDS);

        // Reconnecting clears the disconnect marker and resumes the countdown.
        let reconnected_at = start + WIFI_GRACE_SECONDS + 900;
        session.set_wifi_connected(true, reconnected_at);
        assert!(session.wifi_connected);
        assert_eq!(session.disconnected_at, None);

        session.settle(reconnected_at + 60);
        assert_eq!(session.remaining_seconds, 1_000 - WIFI_GRACE_SECONDS - 60);
    }

    #[test]
    fn wifi_reconnection_never_clears_an_explicit_pause() {
        let start = 20_000;
        let mut session = Session::new("Paused reconnect".into(), "127.0.0.1".into(), start);
        session.remaining_seconds = 900;
        session.paused = true;

        session.set_wifi_connected(false, start);
        session.settle(start + WIFI_GRACE_SECONDS + 300);
        let preserved = session.remaining_seconds;

        session.set_wifi_connected(true, start + WIFI_GRACE_SECONDS + 300);
        assert!(session.wifi_connected);
        assert!(session.paused);
        assert_eq!(session.remaining_seconds, preserved);

        session.settle(start + WIFI_GRACE_SECONDS + 600);
        assert!(session.paused);
        assert_eq!(session.remaining_seconds, preserved);
    }

    #[test]
    fn test_coin_and_voucher_session_lifecycle() {
        init_test_db_once();

        let now = current_timestamp();

        // 1. Active coin payment must add time to the existing session.
        let mut active = Session::new("Active User".into(), "10.0.0.10".into(), now);
        active.remaining_seconds = 100;
        active.paused = true;

        create_session(
            "test-active-session",
            &active,
            "test-mac-active",
            "test-token-active",
        )
        .unwrap();

        let (active_id, active_result, active_token) =
            credit_session_for_payment("test-active-session", "test-mac-active", 50, None).unwrap();

        assert_eq!(active_id, "test-active-session");
        assert_eq!(active_result.remaining_seconds, 150);
        assert!(active_token.is_none());

        let recovery_code = active_result
            .recovery_voucher_code
            .clone()
            .expect("First coin payment must create a recovery voucher");
        assert_eq!(recovery_code.len(), 7);
        assert!(
            recovery_code
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        );
        {
            let read_txn = get_db().begin_read().unwrap();
            let vouchers = read_txn.open_table(VOUCHERS_TABLE).unwrap();
            let record = vouchers.get(recovery_code.as_str()).unwrap().unwrap();
            let recovery_voucher: Voucher = serde_json::from_str(record.value()).unwrap();
            assert!(recovery_voucher.used);
            assert_eq!(recovery_voucher.time, 0);
            assert_eq!(
                recovery_voucher.session_id.as_deref(),
                Some("test-active-session")
            );
            assert_eq!(recovery_voucher.customer_id, active_result.customer_id);
        }

        // Subsequent coin payments reuse the same recovery voucher.
        let (_, second_active_result, second_active_token) =
            credit_session_for_payment("test-active-session", "test-mac-active", 10, None).unwrap();
        assert_eq!(second_active_result.remaining_seconds, 160);
        assert_eq!(
            second_active_result.recovery_voucher_code.as_deref(),
            Some(recovery_code.as_str())
        );
        assert!(second_active_token.is_none());

        // 2. An expired session must be replaced by a new session.
        let mut expired = Session::new(
            "Expired User".into(),
            "10.0.0.11".into(),
            now.saturating_sub(100),
        );
        expired.remaining_seconds = 10;
        expired.last_accounted_at = now.saturating_sub(100);

        create_session(
            "test-expired-session",
            &expired,
            "test-mac-expired",
            "test-token-expired",
        )
        .unwrap();

        let expired_customer_id = get_session("test-expired-session")
            .unwrap()
            .unwrap()
            .customer_id
            .expect("Created session must have a customer ID");

        let (new_id, new_session, new_token) =
            credit_session_for_payment("test-expired-session", "test-mac-expired", 300, None)
                .unwrap();

        assert_ne!(new_id, "test-expired-session");
        assert_eq!(new_session.remaining_seconds, 300);
        assert_eq!(
            new_session.customer_id.as_deref(),
            Some(expired_customer_id.as_str())
        );
        {
            let read_txn = get_db().begin_read().unwrap();
            let customers = read_txn.open_table(CUSTOMERS_TABLE).unwrap();
            let record = customers
                .get(expired_customer_id.as_str())
                .unwrap()
                .unwrap();
            let customer: Customer = serde_json::from_str(record.value()).unwrap();
            assert_eq!(customer.active_session_id, new_id);
        }
        assert!(new_token.is_some());
        assert_eq!(
            find_session_by_mac("test-mac-expired").unwrap(),
            Some(new_id.clone())
        );
        assert!(
            get_session("test-expired-session")
                .unwrap()
                .unwrap()
                .expired_at
                .is_some()
        );

        // 3. An unused voucher must add time to the existing active session.
        let mut voucher_session = Session::new("Voucher User".into(), "10.0.0.12".into(), now);
        voucher_session.remaining_seconds = 200;
        voucher_session.paused = true;

        let voucher_browser_token = generate_browser_token().unwrap();
        create_session_without_device(
            "test-voucher-session",
            &voucher_session,
            &voucher_browser_token,
        )
        .unwrap();
        let voucher_test_mac_id = generate_secure_id().unwrap();
        let voucher_test_mac = format!(
            "02:00:00:{}:{}:{}",
            &voucher_test_mac_id[0..2],
            &voucher_test_mac_id[2..4],
            &voucher_test_mac_id[4..6],
        );
        assert!(
            bind_device_to_session_if_unclaimed("test-voucher-session", voucher_test_mac.as_str(),)
                .unwrap()
        );

        let voucher = Voucher {
            code: "TESTVOUCHER1".into(),
            price: 10.0,
            time: 300,
            used: false,
            max_devices: 1,
            customer_id: None,
            pdf_download_count: 0,
            created_at: Some(now),
            session_id: None,
            redeemed_at: None,
            voucher_reference: None,
        };

        let voucher_json = serde_json::to_string(&voucher).unwrap();
        {
            let write_txn = get_db().begin_write().unwrap();
            {
                let mut table = write_txn.open_table(VOUCHERS_TABLE).unwrap();
                table.insert("TESTVOUCHER1", voucher_json.as_str()).unwrap();
            }
            write_txn.commit().unwrap();
        }

        let (voucher_session_id, credited_session, credited, voucher_token) =
            redeem_voucher_for_customer_session(
                "TESTVOUCHER1",
                Some(&voucher_browser_token),
                Some(voucher_test_mac.as_str()),
            )
            .unwrap();

        assert_eq!(voucher_session_id, "test-voucher-session");
        assert_eq!(credited_session.remaining_seconds, 500);
        assert!(credited);
        assert_eq!(
            credited_session.recovery_voucher_code.as_deref(),
            Some("TESTVOUCHER1")
        );

        let voucher_customer_id = credited_session
            .customer_id
            .clone()
            .expect("Voucher session must have a permanent customer ID");
        {
            let read_txn = get_db().begin_read().unwrap();
            let vouchers = read_txn.open_table(VOUCHERS_TABLE).unwrap();
            let record = vouchers.get("TESTVOUCHER1").unwrap().unwrap();
            let stored_voucher: Voucher = serde_json::from_str(record.value()).unwrap();
            assert_eq!(
                stored_voucher.customer_id.as_deref(),
                Some(voucher_customer_id.as_str())
            );

            let customers = read_txn.open_table(CUSTOMERS_TABLE).unwrap();
            let record = customers
                .get(voucher_customer_id.as_str())
                .unwrap()
                .unwrap();
            let customer: Customer = serde_json::from_str(record.value()).unwrap();
            assert_eq!(customer.active_session_id, "test-voucher-session");
        }

        // 4. Recovering a used retail voucher is allowed only after the full
        // configured disconnect grace, consumes no additional credit, and
        // reconnects the existing session so its countdown resumes.
        set_session_wifi_connected("test-voucher-session", false).unwrap();
        backdate_disconnect_grace("test-voucher-session");
        let (recovered_id, recovered_session, credited_again, recovery_token) =
            redeem_voucher_for_customer_session(
                "TESTVOUCHER1",
                None,
                Some(voucher_test_mac.as_str()),
            )
            .unwrap();

        assert_eq!(recovered_id, "test-voucher-session");
        assert_eq!(recovered_session.remaining_seconds, 500);
        assert!(!credited_again);
        assert!(recovered_session.wifi_connected);
        assert!(recovered_session.disconnected_at.is_none());
        let recovery_token = recovery_token.expect("MAC-based recovery must issue a browser token");
        assert_eq!(
            find_session_by_browser_token(&recovery_token).unwrap(),
            Some("test-voucher-session".to_string())
        );
        assert_eq!(
            find_session_by_browser_token(&voucher_browser_token).unwrap(),
            Some("test-voucher-session".to_string()),
            "Recovery must preserve the previous browser token for repeated same-device recovery"
        );

        // The same recovery code remains reusable after a subsequent
        // disconnect from the same registered device.
        set_session_wifi_connected("test-voucher-session", false).unwrap();
        backdate_disconnect_grace("test-voucher-session");
        assert!(
            redeem_voucher_for_customer_session("TESTVOUCHER1", None, Some("02:00:00:00:00:12"),)
                .is_err(),
            "A different device MAC must not recover the used voucher"
        );
        let (repeated_id, repeated_session, repeated_credited, _) =
            redeem_voucher_for_customer_session(
                "TESTVOUCHER1",
                None,
                Some(voucher_test_mac.as_str()),
            )
            .unwrap();
        assert_eq!(repeated_id, "test-voucher-session");
        assert_eq!(repeated_session.remaining_seconds, 500);
        assert!(!repeated_credited);
        assert!(repeated_session.wifi_connected);

        // Verify coin recovery vouchers inherit the original voucher's
        // device limit when replacing its recovery credential.
        {
            let write_txn = get_db().begin_write().unwrap();
            {
                let mut vouchers = write_txn.open_table(VOUCHERS_TABLE).unwrap();
                let record = vouchers.get("TESTVOUCHER1").unwrap().unwrap();
                let mut retail_voucher: Voucher =
                    serde_json::from_str(record.value()).unwrap();
                drop(record);
                retail_voucher.max_devices = 2;
                let encoded = serde_json::to_string(&retail_voucher).unwrap();
                vouchers.insert("TESTVOUCHER1", encoded.as_str()).unwrap();
            }
            write_txn.commit().unwrap();
        }

        // A later coin payment must replace the redeemed retail voucher with
        // the session's coin-generated recovery voucher.
        let coin_recovery_session = {
            let write_txn = get_db().begin_write().unwrap();
            let (_, session, _) = credit_session_for_payment_in_transaction(
                &write_txn,
                "test-voucher-session",
                None,
                60,
                None,
            )
            .unwrap();
            write_txn.commit().unwrap();
            session
        };
        let coin_recovery_code = coin_recovery_session
            .recovery_voucher_code
            .clone()
            .expect("Voucher-to-coin payment must issue a coin recovery voucher");
        assert_ne!(coin_recovery_code, "TESTVOUCHER1");
        {
            let read_txn = get_db().begin_read().unwrap();
            let vouchers = read_txn.open_table(VOUCHERS_TABLE).unwrap();
            let record = vouchers.get(coin_recovery_code.as_str()).unwrap().unwrap();
            let coin_voucher: Voucher = serde_json::from_str(record.value()).unwrap();
            assert_eq!(coin_voucher.max_devices, 2);
        }
        // Keep the remainder of this legacy single-device recovery test
        // focused on its original grace-period behavior.
        {
            let write_txn = get_db().begin_write().unwrap();
            {
                let mut vouchers = write_txn.open_table(VOUCHERS_TABLE).unwrap();
                let record = vouchers.get(coin_recovery_code.as_str()).unwrap().unwrap();
                let mut coin_voucher: Voucher = serde_json::from_str(record.value()).unwrap();
                drop(record);
                coin_voucher.max_devices = 1;
                let encoded = serde_json::to_string(&coin_voucher).unwrap();
                vouchers.insert(coin_recovery_code.as_str(), encoded.as_str()).unwrap();
            }
            write_txn.commit().unwrap();
        }

        // The current coin recovery code is also usable after the configured
        // disconnect grace, restores only the remaining balance, reconnects
        // the existing session, and remains reusable after another disconnect.
        set_session_wifi_connected("test-voucher-session", false).unwrap();
        backdate_disconnect_grace("test-voucher-session");
        let (_, recovered_coin_session, coin_credited, returned_token) =
            redeem_voucher_for_customer_session(
                coin_recovery_code.as_str(),
                Some(&voucher_browser_token),
                Some(voucher_test_mac.as_str()),
            )
            .unwrap();
        assert!(!coin_credited);
        assert!(recovered_coin_session.wifi_connected);
        assert!(recovered_coin_session.disconnected_at.is_none());
        assert!(recovered_coin_session.remaining_seconds > 0);
        assert_eq!(
            recovered_coin_session.recovery_voucher_code.as_deref(),
            Some(coin_recovery_code.as_str())
        );
        assert_eq!(
            returned_token.as_deref(),
            Some(voucher_browser_token.as_str())
        );

        set_session_wifi_connected("test-voucher-session", false).unwrap();
        backdate_disconnect_grace("test-voucher-session");
        let (_, repeated_coin_recovery, repeated_coin_credited, _) =
            redeem_voucher_for_customer_session(
                coin_recovery_code.as_str(),
                Some(&voucher_browser_token),
                Some(voucher_test_mac.as_str()),
            )
            .unwrap();
        assert!(!repeated_coin_credited);
        assert!(repeated_coin_recovery.wifi_connected);
        assert_eq!(
            repeated_coin_recovery.recovery_voucher_code.as_deref(),
            Some(coin_recovery_code.as_str())
        );

        assert!(
            redeem_voucher_for_customer_session(
                "TESTVOUCHER1",
                None,
                Some(voucher_test_mac.as_str())
            )
            .is_err(),
            "The redeemed retail voucher must be superseded by the coin recovery voucher"
        );
        let (_, repeated_coin_session, _) = {
            let write_txn = get_db().begin_write().unwrap();
            let result = credit_session_for_payment_in_transaction(
                &write_txn,
                "test-voucher-session",
                None,
                30,
                None,
            )
            .unwrap();
            write_txn.commit().unwrap();
            result
        };
        assert_eq!(
            repeated_coin_session.recovery_voucher_code.as_deref(),
            Some(coin_recovery_code.as_str()),
            "Later coin payments must reuse the current coin recovery voucher"
        );

        // 5. An unused voucher after expiry must create a new session.
        let mut expired_voucher_session = Session::new(
            "Expired Voucher User".into(),
            "10.0.0.13".into(),
            now.saturating_sub(100),
        );
        expired_voucher_session.remaining_seconds = 10;
        expired_voucher_session.last_accounted_at = now.saturating_sub(100);

        let expired_voucher_browser_token = generate_browser_token().unwrap();
        create_session_without_device(
            "test-expired-voucher-session",
            &expired_voucher_session,
            &expired_voucher_browser_token,
        )
        .unwrap();
        let expired_voucher_mac_id = generate_secure_id().unwrap();
        let expired_voucher_mac = format!(
            "02:00:00:{}:{}:{}",
            &expired_voucher_mac_id[0..2],
            &expired_voucher_mac_id[2..4],
            &expired_voucher_mac_id[4..6],
        );
        assert!(
            bind_device_to_session_if_unclaimed(
                "test-expired-voucher-session",
                expired_voucher_mac.as_str(),
            )
            .unwrap()
        );

        let expired_voucher = Voucher {
            code: "TESTVOUCHER2".into(),
            price: 10.0,
            time: 600,
            used: false,
            max_devices: 1,
            customer_id: None,
            pdf_download_count: 0,
            created_at: Some(now),
            session_id: None,
            redeemed_at: None,
            voucher_reference: None,
        };

        let expired_voucher_json = serde_json::to_string(&expired_voucher).unwrap();

        {
            let write_txn = get_db().begin_write().unwrap();
            {
                let mut table = write_txn.open_table(VOUCHERS_TABLE).unwrap();
                table
                    .insert("TESTVOUCHER2", expired_voucher_json.as_str())
                    .unwrap();
            }
            write_txn.commit().unwrap();
        }

        let (replacement_id, replacement_session, replacement_credited, replacement_token) =
            redeem_voucher_for_customer_session(
                "TESTVOUCHER2",
                Some(&expired_voucher_browser_token),
                Some(expired_voucher_mac.as_str()),
            )
            .unwrap();

        assert_ne!(replacement_id, "test-expired-voucher-session");
        assert_eq!(replacement_session.remaining_seconds, 600);
        assert_eq!(
            find_session_by_mac(expired_voucher_mac.as_str()).unwrap(),
            Some(replacement_id.clone()),
            "The original device association must follow an expired-session replacement"
        );
        assert!(replacement_credited);

        let replacement_token = replacement_token.expect("Expected a new browser token");
        assert_eq!(
            find_session_by_browser_token(&replacement_token).unwrap(),
            Some(replacement_id.clone())
        );
        assert!(
            get_session("test-expired-voucher-session")
                .unwrap()
                .unwrap()
                .expired_at
                .is_some()
        );
        assert!(voucher_token.is_none());

        // MULTI-VENDO PAYMENT TESTS

        let (vendo_one, vendo_one_credential) = register_vendo("Payment Test Vendo One").unwrap();

        // Reservation requires an authenticated online vendo connection.
        let vendo_connection_generation =
            crate::routes::ws::state::register_vendo_connection(&vendo_one.vendo_id);

        // Registration stores the SHA-256 verifier, not the raw credential.
        let initial_verifier = get_vendo_auth_verifier(&vendo_one.vendo_id)
            .unwrap()
            .expect("Registered vendo should have an authentication verifier");

        let initial_verifier_hex = initial_verifier
            .iter()
            .map(|byte| format!("{:02x}", byte))
            .collect::<String>();

        assert_eq!(
            initial_verifier_hex,
            hash_recovery_token(&vendo_one_credential)
        );

        let mut payment_session = Session::new("Payment Test User".into(), "10.0.0.20".into(), now);
        payment_session.remaining_seconds = 100;
        payment_session.paused = true;

        create_session(
            "test-vendo-payment-session",
            &payment_session,
            "test-vendo-payment-mac",
            "test-vendo-payment-token",
        )
        .unwrap();

        // Reserve this vendo for the payment test session.
        {
            let write_txn = get_db().begin_write().unwrap();
            {
                let mut reservations = write_txn.open_table(VENDO_RESERVATIONS_TABLE).unwrap();

                let reservation = VendoReservation {
                    vendo_id: vendo_one.vendo_id.clone(),
                    session_id: "test-vendo-payment-session".into(),
                    mac: "test-vendo-payment-mac".into(),
                    reserved_at: now,
                    closing: false,
                    coin_value_per_pulse: 1,
                    pulse_debounce_ms: 50,
                    pulse_batch_delay_ms: 200,
                };

                let reservation_json = serde_json::to_string(&reservation).unwrap();

                reservations
                    .insert(vendo_one.vendo_id.as_str(), reservation_json.as_str())
                    .unwrap();
            }
            write_txn.commit().unwrap();
        }
        let event_one = VendoPaymentEvent {
            vendo_id: vendo_one.vendo_id.clone(),
            event_id: "payment-event-1".into(),
            sequence: 1,
            amount: 10,
            pulse_count: 1,
            device_timestamp: 1000,
        };

        // First payment credits the existing session.
        match credit_vendo_payment(
            "test-vendo-payment-session",
            "test-vendo-payment-mac",
            60,
            event_one.clone(),
        )
        .unwrap()
        {
            VendoPaymentResult::Credited { session, .. } => {
                assert_eq!(session.remaining_seconds, 160);
            }
            _ => panic!("First payment should be credited"),
        }

        // A successful payment keeps the reservation for additional coins.
        assert_eq!(
            get_vendo_reservation_for_vendo(&vendo_one.vendo_id)
                .unwrap()
                .unwrap()
                .session_id,
            "test-vendo-payment-session"
        );

        // An identical retry must not credit the session again.
        assert!(matches!(
            credit_vendo_payment(
                "test-vendo-payment-session",
                "test-vendo-payment-mac",
                60,
                event_one.clone(),
            )
            .unwrap(),
            VendoPaymentResult::Duplicate { .. }
        ));

        assert_eq!(
            get_session("test-vendo-payment-session")
                .unwrap()
                .unwrap()
                .remaining_seconds,
            160
        );

        // Simulate a pre-index database: remove the fingerprint, then verify
        // the migration backfills it from the still-retained detailed record.
        let transaction_key = format!(
            "{}:{}{}",
            event_one.vendo_id.len(),
            event_one.vendo_id,
            event_one.event_id
        );
        {
            let write_txn = get_db().begin_write().unwrap();
            {
                let mut dedup = write_txn.open_table(VENDO_PAYMENT_DEDUP_TABLE).unwrap();
                assert!(dedup.remove(transaction_key.as_str()).unwrap().is_some());
            }
            write_txn.commit().unwrap();
        }
        assert_eq!(backfill_vendo_payment_dedup_index().unwrap(), 1);

        // Simulate detailed-history pruning. The permanent index must still
        // recognize this payment and prevent it from being credited twice.
        {
            let write_txn = get_db().begin_write().unwrap();
            {
                let mut transactions = write_txn.open_table(VENDO_TRANSACTIONS_TABLE).unwrap();
                assert!(
                    transactions
                        .remove(transaction_key.as_str())
                        .unwrap()
                        .is_some()
                );
            }
            {
                let mut dedup = write_txn.open_table(VENDO_PAYMENT_DEDUP_TABLE).unwrap();
                assert!(dedup.remove(transaction_key.as_str()).unwrap().is_some());
            }
            write_txn.commit().unwrap();
        }

        assert!(matches!(
            credit_vendo_payment(
                "test-vendo-payment-session",
                "test-vendo-payment-mac",
                60,
                event_one.clone(),
            )
            .unwrap(),
            VendoPaymentResult::Duplicate { .. }
        ));
        assert_eq!(
            get_session("test-vendo-payment-session")
                .unwrap()
                .unwrap()
                .remaining_seconds,
            160
        );

        // Reusing the event ID with different details must remain rejected
        // even after the detailed transaction row has been pruned.
        let mut conflicting_event = event_one.clone();
        conflicting_event.amount = 11;

        assert!(
            credit_vendo_payment(
                "test-vendo-payment-session",
                "test-vendo-payment-mac",
                60,
                conflicting_event,
            )
            .is_err()
        );

        // Sequence 3 must be rejected because sequence 2 is expected.
        let event_three = VendoPaymentEvent {
            vendo_id: vendo_one.vendo_id.clone(),
            event_id: "payment-event-3".into(),
            sequence: 3,
            amount: 5,
            pulse_count: 1,
            device_timestamp: 3000,
        };

        assert!(
            credit_vendo_payment(
                "test-vendo-payment-session",
                "test-vendo-payment-mac",
                30,
                event_three,
            )
            .is_err()
        );

        // The same reservation remains valid for the next coin payment.
        set_vendo_enabled(&vendo_one.vendo_id, true).unwrap();

        // Disabling a vendo must not block a payment that is already reserved.
        set_vendo_enabled(&vendo_one.vendo_id, false).unwrap();

        // Disabled vendos retain valid device authentication.
        assert!(
            get_vendo_auth_verifier(&vendo_one.vendo_id)
                .unwrap()
                .is_some()
        );

        let event_two = VendoPaymentEvent {
            vendo_id: vendo_one.vendo_id.clone(),
            event_id: "payment-event-2".into(),
            sequence: 2,
            amount: 5,
            pulse_count: 1,
            device_timestamp: 2000,
        };

        assert!(matches!(
            credit_vendo_payment(
                "test-vendo-payment-session",
                "test-vendo-payment-mac",
                30,
                event_two,
            )
            .unwrap(),
            VendoPaymentResult::Credited { .. }
        ));

        assert_eq!(
            get_session("test-vendo-payment-session")
                .unwrap()
                .unwrap()
                .remaining_seconds,
            190
        );

        // Rotating a credential replaces the previous verifier.
        let rotated_credential = rotate_vendo_credential(&vendo_one.vendo_id).unwrap();

        let rotated_verifier = get_vendo_auth_verifier(&vendo_one.vendo_id)
            .unwrap()
            .expect("Rotated credential should have a verifier");

        let rotated_verifier_hex = rotated_verifier
            .iter()
            .map(|byte| format!("{:02x}", byte))
            .collect::<String>();

        assert_eq!(
            rotated_verifier_hex,
            hash_recovery_token(&rotated_credential)
        );
        assert_ne!(initial_verifier, rotated_verifier);

        // Revocation removes the verifier from authentication use.
        revoke_vendo_credential(&vendo_one.vendo_id).unwrap();

        assert!(
            get_vendo_auth_verifier(&vendo_one.vendo_id)
                .unwrap()
                .is_none()
        );

        assert!(crate::routes::ws::state::unregister_vendo_connection(
            &vendo_one.vendo_id,
            vendo_connection_generation,
        ));

        // A second vendo starts its own independent sequence at 1.
        let (vendo_two, _) = register_vendo("Payment Test Vendo Two").unwrap();
        let vendo_two_connection_generation =
            crate::routes::ws::state::register_vendo_connection(&vendo_two.vendo_id);

        // Give the second vendo its own independent customer session.
        let mut second_payment_session =
            Session::new("Second Vendo Test User".into(), "10.0.0.21".into(), now);
        second_payment_session.remaining_seconds = 0;
        // Keep this zero-balance session from accruing wall-clock time while
        // the test exercises sequential payment credits.
        second_payment_session.paused = true;

        create_session(
            "test-second-vendo-session",
            &second_payment_session,
            "test-second-vendo-mac",
            "test-second-vendo-token",
        )
        .unwrap();

        // Reserve the second vendo for its own session.
        {
            let write_txn = get_db().begin_write().unwrap();
            {
                let mut reservations = write_txn.open_table(VENDO_RESERVATIONS_TABLE).unwrap();

                let reservation = VendoReservation {
                    vendo_id: vendo_two.vendo_id.clone(),
                    session_id: "test-second-vendo-session".into(),
                    mac: "test-second-vendo-mac".into(),
                    reserved_at: now,
                    closing: false,
                    coin_value_per_pulse: 1,
                    pulse_debounce_ms: 50,
                    pulse_batch_delay_ms: 200,
                };

                let reservation_json = serde_json::to_string(&reservation).unwrap();

                reservations
                    .insert(vendo_two.vendo_id.as_str(), reservation_json.as_str())
                    .unwrap();
            }
            write_txn.commit().unwrap();
        }
        let second_vendo_event_one = VendoPaymentEvent {
            vendo_id: vendo_two.vendo_id.clone(),
            event_id: "second-vendo-event-1".into(),
            sequence: 1,
            amount: 2,
            pulse_count: 1,
            device_timestamp: 4000,
        };

        assert!(matches!(
            credit_vendo_payment_for_session(
                "test-second-vendo-session",
                10,
                second_vendo_event_one,
            )
            .unwrap(),
            VendoPaymentResult::Credited { .. }
        ));

        // The first successful payment keeps the reservation for the next coin.
        // A failed payment must not consume the next sequence number.
        let second_vendo_event_two = VendoPaymentEvent {
            vendo_id: vendo_two.vendo_id.clone(),
            event_id: "second-vendo-event-2".into(),
            sequence: 2,
            amount: 3,
            pulse_count: 1,
            device_timestamp: 5000,
        };

        assert!(
            credit_vendo_payment_for_session(
                "missing-session",
                15,
                second_vendo_event_two.clone(),
            )
            .is_err()
        );

        // A failed payment must leave the reservation intact for retry.
        let retained_reservation = get_vendo_reservation_for_vendo(&vendo_two.vendo_id)
            .unwrap()
            .expect("Failed payment must retain the reservation");
        assert_eq!(retained_reservation.session_id, "test-second-vendo-session");

        // The same event can succeed after the session mapping is corrected.
        assert!(matches!(
            credit_vendo_payment_for_session(
                "test-second-vendo-session",
                15,
                second_vendo_event_two,
            )
            .unwrap(),
            VendoPaymentResult::Credited { .. }
        ));

        assert_eq!(
            get_session("test-second-vendo-session")
                .unwrap()
                .unwrap()
                .remaining_seconds,
            25
        );

        assert_eq!(
            get_vendo_reservation_for_vendo(&vendo_two.vendo_id)
                .unwrap()
                .unwrap()
                .session_id,
            "test-second-vendo-session",
            "A successful payment must keep the customer assigned to this vendo"
        );

        assert!(crate::routes::ws::state::unregister_vendo_connection(
            &vendo_two.vendo_id,
            vendo_two_connection_generation,
        ));
    }

    #[test]
    fn concurrent_reservations_are_exclusive_per_vendo_and_session() {
        init_test_db_once();

        use std::sync::{Arc, Barrier};
        use std::thread;

        let (vendo, _) = register_vendo("Reservation Race Test").unwrap();
        let generation = crate::routes::ws::state::register_vendo_connection(&vendo.vendo_id);

        let session_one = generate_secure_id().unwrap();
        let session_two = generate_secure_id().unwrap();

        let mut first = Session::new(
            "Reservation Customer One".into(),
            "10.0.0.31".into(),
            current_timestamp(),
        );
        first.remaining_seconds = 120;
        create_session(
            &session_one,
            &first,
            &format!("mac-{}", session_one),
            &format!("token-{}", session_one),
        )
        .unwrap();

        let mut second = Session::new(
            "Reservation Customer Two".into(),
            "10.0.0.32".into(),
            current_timestamp(),
        );
        second.remaining_seconds = 120;
        create_session(
            &session_two,
            &second,
            &format!("mac-{}", session_two),
            &format!("token-{}", session_two),
        )
        .unwrap();

        let barrier = Arc::new(Barrier::new(3));
        let vendo_one = vendo.vendo_id.clone();
        let session_one_for_thread = session_one.clone();
        let barrier_one = Arc::clone(&barrier);
        let first_attempt = thread::spawn(move || {
            barrier_one.wait();
            reserve_vendo_for_customer_session(&vendo_one, &session_one_for_thread)
        });

        let vendo_two = vendo.vendo_id.clone();
        let session_two_for_thread = session_two.clone();
        let barrier_two = Arc::clone(&barrier);
        let second_attempt = thread::spawn(move || {
            barrier_two.wait();
            reserve_vendo_for_customer_session(&vendo_two, &session_two_for_thread)
        });

        barrier.wait();

        let first_result = first_attempt.join().unwrap();
        let second_result = second_attempt.join().unwrap();

        assert_ne!(
            first_result.is_ok(),
            second_result.is_ok(),
            "Exactly one customer must reserve a vendo when requests race"
        );

        let winning_session = if first_result.is_ok() {
            session_one.as_str()
        } else {
            session_two.as_str()
        };

        let stored = get_vendo_reservation_for_vendo(&vendo.vendo_id)
            .unwrap()
            .expect("The winning reservation must be stored");
        assert_eq!(stored.session_id, winning_session);

        // A session that already owns one reservation cannot reserve another vendo.
        let (second_vendo, _) = register_vendo("Second Reservation Race Test").unwrap();
        let second_generation =
            crate::routes::ws::state::register_vendo_connection(&second_vendo.vendo_id);

        assert!(
            reserve_vendo_for_customer_session(&second_vendo.vendo_id, winning_session).is_err(),
            "A customer session must not reserve two vendos"
        );

        assert!(
            get_vendo_reservation_for_vendo(&second_vendo.vendo_id)
                .unwrap()
                .is_none()
        );

        assert!(release_vendo_reservation_for_session(winning_session).unwrap());

        assert!(crate::routes::ws::state::unregister_vendo_connection(
            &vendo.vendo_id,
            generation,
        ));
        assert!(crate::routes::ws::state::unregister_vendo_connection(
            &second_vendo.vendo_id,
            second_generation,
        ));
    }

    #[test]
    fn expired_session_drains_pending_vendo_payment_before_releasing_reservation() {
        init_test_db_once();

        let now = current_timestamp();
        let (vendo, _) = register_vendo("Expired Reservation Drain Test").unwrap();
        let generation = crate::routes::ws::state::register_vendo_connection(&vendo.vendo_id);

        let expired_session_id = generate_secure_id().unwrap();
        let mut expired_session = Session::new(
            "Expiring Reservation Customer".into(),
            "10.0.0.41".into(),
            now,
        );
        expired_session.remaining_seconds = 10;
        expired_session.last_accounted_at = now;
        create_session(
            &expired_session_id,
            &expired_session,
            &format!("mac-{}", expired_session_id),
            &format!("token-{}", expired_session_id),
        )
        .unwrap();

        reserve_vendo_for_customer_session(&vendo.vendo_id, &expired_session_id).unwrap();

        let settled = settle_and_get_session(&expired_session_id, now + 11)
            .unwrap()
            .expect("Expired session should still be retrievable");
        assert_eq!(settled.remaining_seconds, 0);
        assert!(settled.expired_at.is_some());

        let closing_reservation = get_vendo_reservation_for_vendo(&vendo.vendo_id)
            .unwrap()
            .expect("Expired session reservation must remain until drain acknowledgement");
        assert_eq!(closing_reservation.session_id, expired_session_id);
        assert!(closing_reservation.closing);

        let event = VendoPaymentEvent {
            vendo_id: vendo.vendo_id.clone(),
            event_id: format!("expiry-drain-{}", generate_secure_id().unwrap()),
            sequence: 1,
            amount: 1,
            pulse_count: 1,
            device_timestamp: now + 11,
        };
        let credited = credit_vendo_payment_for_session(&expired_session_id, 60, event.clone())
            .expect("A durable pending payment must still be credited while closing");
        match credited {
            VendoPaymentResult::Credited {
                session_id,
                session,
                ..
            } => {
                assert_eq!(session_id, expired_session_id);
                assert_eq!(session.remaining_seconds, 60);
                assert!(session.expired_at.is_none());
            }
            VendoPaymentResult::Duplicate { .. } => panic!("First payment must be credited"),
        }

        let duplicate = credit_vendo_payment_for_session(&expired_session_id, 60, event)
            .expect("Retrying the same pending payment must be safe");
        assert!(matches!(duplicate, VendoPaymentResult::Duplicate { .. }));
        assert_eq!(
            get_session(&expired_session_id)
                .unwrap()
                .unwrap()
                .remaining_seconds,
            60,
            "A retried payment must not credit the customer twice"
        );

        assert!(
            get_vendo_reservation_for_vendo(&vendo.vendo_id)
                .unwrap()
                .is_some(),
            "The reservation must remain until the vendo confirms its queue is empty"
        );
        assert_eq!(
            complete_vendo_reservation_drain(&vendo.vendo_id, &expired_session_id).unwrap(),
            VendoReservationDrainResult::Released
        );
        assert!(
            get_vendo_reservation_for_vendo(&vendo.vendo_id)
                .unwrap()
                .is_none(),
            "The reservation is released only after the drain acknowledgement"
        );

        let replacement_session_id = generate_secure_id().unwrap();
        let mut replacement_session = Session::new(
            "Replacement Reservation Customer".into(),
            "10.0.0.42".into(),
            now + 2,
        );
        replacement_session.remaining_seconds = 120;
        create_session(
            &replacement_session_id,
            &replacement_session,
            &format!("mac-{}", replacement_session_id),
            &format!("token-{}", replacement_session_id),
        )
        .unwrap();

        reserve_vendo_for_customer_session(&vendo.vendo_id, &replacement_session_id)
            .expect("A different customer must be able to reserve the vendo after drain");

        assert!(release_vendo_reservation_for_session(&replacement_session_id).unwrap());
        assert!(crate::routes::ws::state::unregister_vendo_connection(
            &vendo.vendo_id,
            generation,
        ));
    }

    #[test]
    fn stress_test_ten_vendos_process_payments_concurrently() {
        use std::sync::{Arc, Barrier};
        use std::thread;

        init_test_db_once();

        const VENDO_COUNT: usize = 10;
        let test_id = generate_secure_id().expect("test ID generation should succeed");
        let barrier = Arc::new(Barrier::new(VENDO_COUNT + 1));
        let mut workers = Vec::with_capacity(VENDO_COUNT);
        let mut generations = Vec::with_capacity(VENDO_COUNT);
        let mut expected_sessions = Vec::with_capacity(VENDO_COUNT);

        // Prepare ten independently authenticated, online vendos. Each one
        // owns a different customer session and active reservation.
        for index in 0..VENDO_COUNT {
            let (vendo, _credential) = register_vendo(&format!("Stress Vendo {index}"))
                .expect("vendo registration should succeed");
            let generation = crate::routes::ws::state::register_vendo_connection(&vendo.vendo_id);

            let session_id = format!("concurrent-payment-{test_id}-{index}");
            let mac = format!(
                "02:10:00:{:02x}:{:02x}:{:02x}",
                index / 256,
                index % 256,
                index + 1
            );
            let token = format!("concurrent-token-{test_id}-{index}");
            let mut session = Session::new(
                format!("Concurrent Customer {index}"),
                "127.0.0.1".to_string(),
                current_timestamp(),
            );
            session.remaining_seconds = 100;
            session.last_accounted_at = current_timestamp() + 60;

            create_session(&session_id, &session, &mac, &token)
                .expect("customer session creation should succeed");
            reserve_vendo_for_customer_session(&vendo.vendo_id, &session_id)
                .expect("each vendo should reserve its customer session");

            let barrier_for_worker = Arc::clone(&barrier);
            let session_for_worker = session_id.clone();
            let vendo_for_worker = vendo.vendo_id.clone();
            let event_id = format!("payment-{test_id}-{index}");

            workers.push(thread::spawn(move || {
                barrier_for_worker.wait();

                credit_vendo_payment_for_session(
                    &session_for_worker,
                    60,
                    VendoPaymentEvent {
                        vendo_id: vendo_for_worker,
                        event_id,
                        sequence: 1,
                        amount: 10,
                        pulse_count: 1,
                        device_timestamp: 1,
                    },
                )
            }));

            generations.push((vendo.vendo_id, generation));
            expected_sessions.push(session_id);
        }

        // Release all ten payment workers together to contend for redb's
        // serialized write transaction and verify every payment completes.
        barrier.wait();

        for (index, worker) in workers.into_iter().enumerate() {
            let result = worker
                .join()
                .expect("payment worker thread should not panic")
                .expect("concurrent payment should be accepted");

            assert!(
                matches!(result, VendoPaymentResult::Credited { .. }),
                "Payment {index} should be credited exactly once"
            );

            let session = get_session(&expected_sessions[index])
                .expect("session lookup should succeed")
                .expect("customer session should still exist");
            assert_eq!(
                session.remaining_seconds, 160,
                "Payment {index} should add 60 seconds to its own session"
            );
        }

        for (vendo_id, generation) in generations {
            assert!(
                crate::routes::ws::state::unregister_vendo_connection(&vendo_id, generation,),
                "Test vendo connection should unregister cleanly"
            );
        }
    }
}

#[cfg(test)]
mod database_permission_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn database_file_permissions_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let path = std::env::temp_dir().join(format!(
            "librefi-db-permissions-{}.redb",
            generate_secure_id().expect("secure test filename")
        ));
        std::fs::write(&path, b"test").expect("create test database file");
        restrict_database_file_permissions(path.to_str().unwrap())
            .expect("restrict database file permissions");

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::remove_file(path).expect("remove test database file");
    }
}

/// User-defined labels for physical interfaces on the LibreFi host. Labels are
/// descriptive metadata only; they do not alter network configuration.
pub fn get_switch_port_labels() -> Result<std::collections::BTreeMap<String, String>, String> {
    let txn = get_db().begin_read().map_err(|e| e.to_string())?;
    let table = txn.open_table(CONFIG_TABLE).map_err(|e| e.to_string())?;
    match table
        .get("switch_local_interface_labels")
        .map_err(|e| e.to_string())?
    {
        Some(value) => serde_json::from_str(value.value()).map_err(|e| e.to_string()),
        None => Ok(std::collections::BTreeMap::new()),
    }
}

pub fn set_switch_port_label(interface: &str, label: Option<&str>) -> Result<(), String> {
    let mut labels = get_switch_port_labels()?;
    match label {
        Some(value) if !value.trim().is_empty() => {
            labels.insert(interface.to_string(), value.trim().to_string());
        }
        _ => {
            labels.remove(interface);
        }
    }
    let encoded = serde_json::to_string(&labels).map_err(|e| e.to_string())?;
    let txn = get_db().begin_write().map_err(|e| e.to_string())?;
    {
        let mut table = txn.open_table(CONFIG_TABLE).map_err(|e| e.to_string())?;
        table
            .insert("switch_local_interface_labels", encoded.as_str())
            .map_err(|e| e.to_string())?;
    }
    txn.commit().map_err(|e| e.to_string())
}

#[cfg(test)]
mod reservation_drain_state_tests {
    use super::{
        VENDO_RESERVATIONS_TABLE, VendoReservation, VendoReservationDrainResult,
        complete_vendo_reservation_drain, generate_secure_id, get_db, init_test_db_once,
        register_vendo,
    };
    #[test]
    fn reservation_drain_ack_distinguishes_released_already_released_and_not_released() {
        init_test_db_once();
        let (vendo, _) = register_vendo("Drain acknowledgement test").unwrap();
        let session_id = format!("drain-session-{}", generate_secure_id().unwrap());

        let reservation = VendoReservation {
            vendo_id: vendo.vendo_id.clone(),
            session_id: session_id.clone(),
            mac: String::new(),
            reserved_at: 1,
            closing: false,
            coin_value_per_pulse: 1,
            pulse_debounce_ms: 50,
            pulse_batch_delay_ms: 200,
        };
        {
            let txn = get_db().begin_write().unwrap();
            {
                let mut table = txn.open_table(VENDO_RESERVATIONS_TABLE).unwrap();
                let encoded = serde_json::to_string(&reservation).unwrap();
                table
                    .insert(vendo.vendo_id.as_str(), encoded.as_str())
                    .unwrap();
            }
            txn.commit().unwrap();
        }

        assert_eq!(
            complete_vendo_reservation_drain(&vendo.vendo_id, &session_id).unwrap(),
            VendoReservationDrainResult::NotReleased
        );

        {
            let txn = get_db().begin_write().unwrap();
            {
                let mut table = txn.open_table(VENDO_RESERVATIONS_TABLE).unwrap();
                let mut closing = reservation.clone();
                closing.closing = true;
                let encoded = serde_json::to_string(&closing).unwrap();
                table
                    .insert(vendo.vendo_id.as_str(), encoded.as_str())
                    .unwrap();
            }
            txn.commit().unwrap();
        }

        assert_eq!(
            complete_vendo_reservation_drain(&vendo.vendo_id, &session_id).unwrap(),
            VendoReservationDrainResult::Released
        );
        assert_eq!(
            complete_vendo_reservation_drain(&vendo.vendo_id, &session_id).unwrap(),
            VendoReservationDrainResult::AlreadyReleased
        );
    }
}

#[cfg(test)]
mod customer_vendo_reservation_eligibility_tests {
    use super::{Session, current_timestamp, customer_session_can_reserve_vendo};

    #[test]
    fn new_vendo_reservation_requires_a_live_connected_unpaused_session() {
        let now = current_timestamp();

        let mut active = Session::new("Active customer".into(), "10.0.0.2".into(), now);
        assert!(
            customer_session_can_reserve_vendo(&mut active, now),
            "a connected, unexpired zero-credit session must be able to reserve a vendo for coin insertion"
        );

        let mut paused = Session::new("Paused customer".into(), "10.0.0.3".into(), now);
        paused.remaining_seconds = 600;
        paused.paused = true;
        assert!(!customer_session_can_reserve_vendo(&mut paused, now));

        let mut disconnected = Session::new("Disconnected customer".into(), "10.0.0.4".into(), now);
        disconnected.set_wifi_connected(false, now);
        assert!(!customer_session_can_reserve_vendo(&mut disconnected, now));

        let mut expired = Session::new("Expired customer".into(), "10.0.0.5".into(), now);
        expired.expired_at = Some(now);
        assert!(!customer_session_can_reserve_vendo(&mut expired, now));
    }
}

#[cfg(test)]
mod recovery_grace_tests {
    use super::disconnect_grace_elapsed;

    #[test]
    fn recovery_grace_requires_the_full_configured_interval() {
        assert!(!disconnect_grace_elapsed(1_000, 1_419, 420));
        assert!(disconnect_grace_elapsed(1_000, 1_420, 420));
        assert!(disconnect_grace_elapsed(1_000, 1_421, 420));
    }
}
