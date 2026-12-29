use crate::utils::db::{
    SALES_TABLE, VENDO_PAYMENT_DEDUP_TABLE, VENDO_SALES_ARCHIVE_TABLE, VENDO_SEQUENCES_TABLE,
    VENDO_TRANSACTIONS_TABLE, VendoTransaction, backfill_vendo_payment_dedup_index_before, get_db,
};
use redb::ReadableTable;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

pub const SALES_DETAIL_RETENTION_SECONDS: u64 = 120 * 24 * 60 * 60;
const PH_OFFSET_SECONDS: u64 = 8 * 60 * 60;
static LAST_SUCCESSFUL_RETENTION_DAY: OnceLock<Mutex<Option<u64>>> = OnceLock::new();

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SalesRetentionResult {
    pub deleted_transactions: usize,
    pub deleted_fingerprints: usize,
    pub deleted_archive_days: usize,
    pub deleted_legacy_sales_days: usize,
}

/// Deletes individual coin transaction details, their event fingerprints, and
/// legacy daily sales rows, and archive rows older than 120 days. The latest per-vendo
/// sequence record is deliberately retained indefinitely.
pub fn archive_and_prune_expired_coin_transactions(
    now: u64,
) -> Result<SalesRetentionResult, String> {
    let local_day = now.saturating_add(PH_OFFSET_SECONDS) / 86_400;
    let last_run = LAST_SUCCESSFUL_RETENTION_DAY.get_or_init(|| Mutex::new(None));
    let mut last_run = last_run
        .lock()
        .map_err(|_| "Sales retention schedule lock is unavailable".to_string())?;
    if *last_run == Some(local_day) {
        return Ok(SalesRetentionResult::default());
    }

    let result = archive_and_prune_expired_coin_transactions_inner(now)?;
    *last_run = Some(local_day);
    Ok(result)
}

fn archive_and_prune_expired_coin_transactions_inner(
    now: u64,
) -> Result<SalesRetentionResult, String> {
    let cutoff = now.saturating_sub(SALES_DETAIL_RETENTION_SECONDS);

    // Backfill only recent transactions before pruning. If this fails, no
    // transaction details or fingerprints are removed.
    backfill_vendo_payment_dedup_index_before(cutoff)?;

    let cutoff_local_day = cutoff.saturating_add(PH_OFFSET_SECONDS) / 86_400;
    let write_txn = get_db().begin_write().map_err(|e| e.to_string())?;

    let mut remove_transaction_keys = Vec::<String>::new();
    let mut keep_fingerprint_keys = HashSet::<String>::new();
    {
        let transactions = write_txn
            .open_table(VENDO_TRANSACTIONS_TABLE)
            .map_err(|e| e.to_string())?;
        for entry in transactions.iter().map_err(|e| e.to_string())? {
            let (key, value) = entry.map_err(|e| e.to_string())?;
            let transaction: VendoTransaction =
                serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
            if transaction.received_at < cutoff {
                remove_transaction_keys.push(key.value().to_string());
            } else {
                keep_fingerprint_keys.insert(key.value().to_string());
            }
        }
    }

    if !remove_transaction_keys.is_empty() {
        let mut transactions = write_txn
            .open_table(VENDO_TRANSACTIONS_TABLE)
            .map_err(|e| e.to_string())?;
        for key in &remove_transaction_keys {
            transactions
                .remove(key.as_str())
                .map_err(|e| e.to_string())?;
        }
    }

    // Keep fingerprints only while their matching detailed transaction remains.
    // This also clears orphaned fingerprints left by the previous archive policy.
    let mut fingerprint_keys_to_remove = Vec::<String>::new();
    {
        let dedup = write_txn
            .open_table(VENDO_PAYMENT_DEDUP_TABLE)
            .map_err(|e| e.to_string())?;
        for entry in dedup.iter().map_err(|e| e.to_string())? {
            let (key, _value) = entry.map_err(|e| e.to_string())?;
            if !keep_fingerprint_keys.contains(key.value()) {
                fingerprint_keys_to_remove.push(key.value().to_string());
            }
        }
    }
    let deleted_fingerprints = fingerprint_keys_to_remove.len();
    if !fingerprint_keys_to_remove.is_empty() {
        let mut dedup = write_txn
            .open_table(VENDO_PAYMENT_DEDUP_TABLE)
            .map_err(|e| e.to_string())?;
        for key in &fingerprint_keys_to_remove {
            dedup.remove(key.as_str()).map_err(|e| e.to_string())?;
        }
    }

    let mut archive_keys = Vec::<u64>::new();
    {
        let archive = write_txn
            .open_table(VENDO_SALES_ARCHIVE_TABLE)
            .map_err(|e| e.to_string())?;
        for entry in archive.iter().map_err(|e| e.to_string())? {
            let (key, _value) = entry.map_err(|e| e.to_string())?;
            if key.value() < cutoff_local_day {
                archive_keys.push(key.value());
            }
        }
    }
    if !archive_keys.is_empty() {
        let mut archive = write_txn
            .open_table(VENDO_SALES_ARCHIVE_TABLE)
            .map_err(|e| e.to_string())?;
        for day in &archive_keys {
            archive.remove(*day).map_err(|e| e.to_string())?;
        }
    }

    // Prune the legacy daily coin-sales table using the same Philippine-local
    // calendar-day cutoff as the detailed sales retention window.
    let mut legacy_sales_days = Vec::<u32>::new();
    {
        let sales = write_txn
            .open_table(SALES_TABLE)
            .map_err(|e| e.to_string())?;
        for entry in sales.iter().map_err(|e| e.to_string())? {
            let (day, _amount) = entry.map_err(|e| e.to_string())?;
            if (day.value() as u64) < cutoff_local_day {
                legacy_sales_days.push(day.value());
            }
        }
    }
    if !legacy_sales_days.is_empty() {
        let mut sales = write_txn
            .open_table(SALES_TABLE)
            .map_err(|e| e.to_string())?;
        for day in &legacy_sales_days {
            sales.remove(*day).map_err(|e| e.to_string())?;
        }
    }

    // Sequence state is deliberately untouched: one latest high-water record
    // per vendo remains indefinitely, including after a vendo is deleted.
    let _sequences = write_txn
        .open_table(VENDO_SEQUENCES_TABLE)
        .map_err(|e| e.to_string())?;
    drop(_sequences);

    write_txn.commit().map_err(|e| e.to_string())?;

    Ok(SalesRetentionResult {
        deleted_transactions: remove_transaction_keys.len(),
        deleted_fingerprints,
        deleted_archive_days: archive_keys.len(),
        deleted_legacy_sales_days: legacy_sales_days.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        SALES_DETAIL_RETENTION_SECONDS, archive_and_prune_expired_coin_transactions_inner,
    };
    use crate::utils::db::{
        SALES_TABLE, VENDO_PAYMENT_DEDUP_TABLE, VENDO_SALES_ARCHIVE_TABLE, VENDO_SEQUENCES_TABLE,
        VENDO_TRANSACTIONS_TABLE, VendoSequence, VendoTransaction, current_timestamp,
        generate_secure_id, get_db,
    };
    use redb::{ReadableDatabase, ReadableTable};

    #[test]
    fn deletes_old_coin_details_and_fingerprints_but_keeps_recent_data_and_sequence() {
        crate::utils::db::init_test_db_once();

        let now = current_timestamp();
        let vendo_id = format!("retention-vendo-{}", generate_secure_id().unwrap());
        let old_event_id = generate_secure_id().unwrap();
        let recent_event_id = generate_secure_id().unwrap();
        let old_key = format!("{}:{}{}", vendo_id.len(), vendo_id, old_event_id);
        let recent_key = format!("{}:{}{}", vendo_id.len(), vendo_id, recent_event_id);
        let old_received_at = now.saturating_sub(SALES_DETAIL_RETENTION_SECONDS + 86_400);
        let recent_received_at = now.saturating_sub(10 * 86_400);
        let old_day = old_received_at.saturating_add(8 * 60 * 60) / 86_400;
        let recent_day = recent_received_at.saturating_add(8 * 60 * 60) / 86_400;

        let old_transaction = VendoTransaction {
            vendo_id: vendo_id.clone(),
            event_id: old_event_id,
            sequence: 1,
            amount: 17,
            pulse_count: 2,
            device_timestamp: 100,
            received_at: old_received_at,
            status: "credited".to_string(),
        };
        let recent_transaction = VendoTransaction {
            vendo_id: vendo_id.clone(),
            event_id: recent_event_id,
            sequence: 2,
            amount: 9,
            pulse_count: 1,
            device_timestamp: 200,
            received_at: recent_received_at,
            status: "credited".to_string(),
        };
        let sequence = VendoSequence {
            vendo_id: vendo_id.clone(),
            sequence: 2,
            event_id: "latest-event".to_string(),
            received_at: now,
            event_fingerprint: "latest-event-fingerprint".to_string(),
        };

        {
            let write_txn = get_db().begin_write().unwrap();
            {
                let mut transactions = write_txn.open_table(VENDO_TRANSACTIONS_TABLE).unwrap();
                let old_json = serde_json::to_string(&old_transaction).unwrap();
                let recent_json = serde_json::to_string(&recent_transaction).unwrap();
                transactions
                    .insert(old_key.as_str(), old_json.as_str())
                    .unwrap();
                transactions
                    .insert(recent_key.as_str(), recent_json.as_str())
                    .unwrap();
            }
            {
                let mut dedup = write_txn.open_table(VENDO_PAYMENT_DEDUP_TABLE).unwrap();
                dedup
                    .insert(old_key.as_str(), "legacy-old-fingerprint")
                    .unwrap();
                dedup
                    .insert("orphaned-old-fingerprint", "orphaned")
                    .unwrap();
            }
            {
                let mut sales = write_txn.open_table(SALES_TABLE).unwrap();
                sales.insert(old_day as u32, 17).unwrap();
                sales.insert(recent_day as u32, 9).unwrap();
            }
            {
                let mut archive = write_txn.open_table(VENDO_SALES_ARCHIVE_TABLE).unwrap();
                archive
                    .insert(old_day, r#"{ "day": 1, "coin_total": 17 }"#)
                    .unwrap();
                archive
                    .insert(recent_day, r#"{ "day": 2, "coin_total": 9 }"#)
                    .unwrap();
            }
            {
                let mut sequences = write_txn.open_table(VENDO_SEQUENCES_TABLE).unwrap();
                let sequence_json = serde_json::to_string(&sequence).unwrap();
                sequences
                    .insert(vendo_id.as_str(), sequence_json.as_str())
                    .unwrap();
            }
            write_txn.commit().unwrap();
        }

        let first = archive_and_prune_expired_coin_transactions_inner(now).unwrap();
        assert_eq!(first.deleted_transactions, 1);
        assert!(first.deleted_fingerprints >= 2);
        assert_eq!(first.deleted_archive_days, 1);
        assert_eq!(first.deleted_legacy_sales_days, 1);

        {
            let read_txn = get_db().begin_read().unwrap();
            let transactions = read_txn.open_table(VENDO_TRANSACTIONS_TABLE).unwrap();
            assert!(transactions.get(old_key.as_str()).unwrap().is_none());
            assert!(transactions.get(recent_key.as_str()).unwrap().is_some());

            let dedup = read_txn.open_table(VENDO_PAYMENT_DEDUP_TABLE).unwrap();
            assert!(dedup.get(old_key.as_str()).unwrap().is_none());
            assert!(dedup.get("orphaned-old-fingerprint").unwrap().is_none());
            assert!(dedup.get(recent_key.as_str()).unwrap().is_some());

            let sales = read_txn.open_table(SALES_TABLE).unwrap();
            assert!(sales.get(old_day as u32).unwrap().is_none());
            assert_eq!(sales.get(recent_day as u32).unwrap().unwrap().value(), 9);

            let archive = read_txn.open_table(VENDO_SALES_ARCHIVE_TABLE).unwrap();
            assert!(archive.get(old_day).unwrap().is_none());
            assert!(archive.get(recent_day).unwrap().is_some());

            let sequences = read_txn.open_table(VENDO_SEQUENCES_TABLE).unwrap();
            let saved: VendoSequence =
                serde_json::from_str(sequences.get(vendo_id.as_str()).unwrap().unwrap().value())
                    .unwrap();
            assert_eq!(saved.sequence, 2);
        }

        let second = archive_and_prune_expired_coin_transactions_inner(now).unwrap();
        assert_eq!(second, Default::default());
    }
}
