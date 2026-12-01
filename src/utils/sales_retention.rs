use crate::utils::db::{
    VENDO_SALES_ARCHIVE_TABLE, VENDO_TRANSACTIONS_TABLE, VendoTransaction,
    backfill_vendo_payment_dedup_index, get_db,
};
use redb::ReadableTable;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

pub const SALES_DETAIL_RETENTION_SECONDS: u64 = 120 * 24 * 60 * 60;
const PH_OFFSET_SECONDS: u64 = 8 * 60 * 60;
static LAST_SUCCESSFUL_RETENTION_DAY: OnceLock<Mutex<Option<u64>>> = OnceLock::new();

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArchivedVendoSales {
    pub coin_total: u64,
    pub transactions: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DailySalesArchive {
    pub day: u64,
    pub coin_total: u64,
    pub coin_transactions: u64,
    pub per_vendo: BTreeMap<String, ArchivedVendoSales>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SalesRetentionResult {
    pub archived_transactions: usize,
    pub archived_days: usize,
}

/// Archives credited coin transactions older than 120 days and removes their
/// detailed rows in the same redb write transaction. Replay fingerprints are
/// backfilled and committed first; if backfill fails, no detail is pruned.
/// Voucher records are intentionally never deleted by this maintenance task.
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
    // This must succeed before pruning: it permanently protects every legacy
    // event ID against replay after its detailed transaction row is removed.
    backfill_vendo_payment_dedup_index()?;

    let cutoff = now.saturating_sub(SALES_DETAIL_RETENTION_SECONDS);
    let write_txn = get_db().begin_write().map_err(|e| e.to_string())?;
    let mut grouped = BTreeMap::<u64, DailySalesArchive>::new();
    let mut remove_keys = Vec::<String>::new();

    {
        let transactions = write_txn
            .open_table(VENDO_TRANSACTIONS_TABLE)
            .map_err(|e| e.to_string())?;
        for entry in transactions.iter().map_err(|e| e.to_string())? {
            let (key, value) = entry.map_err(|e| e.to_string())?;
            let transaction: VendoTransaction =
                serde_json::from_str(value.value()).map_err(|e| e.to_string())?;

            if transaction.status != "credited" || transaction.received_at >= cutoff {
                continue;
            }

            let day = transaction.received_at.saturating_add(PH_OFFSET_SECONDS) / 86_400;
            let daily = grouped.entry(day).or_insert_with(|| DailySalesArchive {
                day,
                ..DailySalesArchive::default()
            });
            daily.coin_total = daily.coin_total.saturating_add(transaction.amount as u64);
            daily.coin_transactions = daily.coin_transactions.saturating_add(1);

            let vendo = daily
                .per_vendo
                .entry(transaction.vendo_id)
                .or_insert_with(ArchivedVendoSales::default);
            vendo.coin_total = vendo.coin_total.saturating_add(transaction.amount as u64);
            vendo.transactions = vendo.transactions.saturating_add(1);

            remove_keys.push(key.value().to_string());
        }
    }

    let archived_days = grouped.len();
    {
        let mut archive = write_txn
            .open_table(VENDO_SALES_ARCHIVE_TABLE)
            .map_err(|e| e.to_string())?;

        for (day, mut addition) in grouped {
            if let Some(existing) = archive
                .get(day)
                .map_err(|e| e.to_string())?
                .map(|value| value.value().to_string())
            {
                let previous: DailySalesArchive =
                    serde_json::from_str(&existing).map_err(|e| e.to_string())?;
                if previous.day != day {
                    return Err("Sales archive day key mismatch".to_string());
                }
                addition.coin_total = addition.coin_total.saturating_add(previous.coin_total);
                addition.coin_transactions = addition
                    .coin_transactions
                    .saturating_add(previous.coin_transactions);
                for (vendo_id, previous_vendo) in previous.per_vendo {
                    let current = addition
                        .per_vendo
                        .entry(vendo_id)
                        .or_insert_with(ArchivedVendoSales::default);
                    current.coin_total =
                        current.coin_total.saturating_add(previous_vendo.coin_total);
                    current.transactions = current
                        .transactions
                        .saturating_add(previous_vendo.transactions);
                }
            }

            let json = serde_json::to_string(&addition).map_err(|e| e.to_string())?;
            archive
                .insert(day, json.as_str())
                .map_err(|e| e.to_string())?;
        }
    }

    if !remove_keys.is_empty() {
        let mut transactions = write_txn
            .open_table(VENDO_TRANSACTIONS_TABLE)
            .map_err(|e| e.to_string())?;
        for key in &remove_keys {
            transactions
                .remove(key.as_str())
                .map_err(|e| e.to_string())?;
        }
    }

    write_txn.commit().map_err(|e| e.to_string())?;

    Ok(SalesRetentionResult {
        archived_transactions: remove_keys.len(),
        archived_days,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        DailySalesArchive, PH_OFFSET_SECONDS, SALES_DETAIL_RETENTION_SECONDS,
        archive_and_prune_expired_coin_transactions_inner,
    };
    use crate::utils::db::{
        VENDO_PAYMENT_DEDUP_TABLE, VENDO_SALES_ARCHIVE_TABLE, VENDO_TRANSACTIONS_TABLE,
        VendoTransaction, current_timestamp, generate_secure_id, get_db,
    };
    use redb::{ReadableDatabase, ReadableTable};

    #[test]
    fn archives_old_coin_sales_once_and_keeps_recent_details_and_replay_protection() {
        crate::utils::db::init_test_db_once();

        let now = current_timestamp();
        let vendo_id = format!("retention-vendo-{}", generate_secure_id().unwrap());
        let old_event_id = generate_secure_id().unwrap();
        let recent_event_id = generate_secure_id().unwrap();
        let old_key = format!("{}:{}{}", vendo_id.len(), vendo_id, old_event_id);
        let recent_key = format!("{}:{}{}", vendo_id.len(), vendo_id, recent_event_id);
        let old_received_at = now.saturating_sub(SALES_DETAIL_RETENTION_SECONDS + 86_400);
        let recent_received_at = now.saturating_sub(10 * 86_400);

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
            write_txn.commit().unwrap();
        }

        let first = archive_and_prune_expired_coin_transactions_inner(now).unwrap();
        assert_eq!(first.archived_transactions, 1);
        assert_eq!(first.archived_days, 1);

        let old_day = old_received_at.saturating_add(PH_OFFSET_SECONDS) / 86_400;
        {
            let read_txn = get_db().begin_read().unwrap();
            let transactions = read_txn.open_table(VENDO_TRANSACTIONS_TABLE).unwrap();
            assert!(transactions.get(old_key.as_str()).unwrap().is_none());
            assert!(transactions.get(recent_key.as_str()).unwrap().is_some());

            let dedup = read_txn.open_table(VENDO_PAYMENT_DEDUP_TABLE).unwrap();
            assert!(dedup.get(old_key.as_str()).unwrap().is_some());

            let archive = read_txn.open_table(VENDO_SALES_ARCHIVE_TABLE).unwrap();
            let saved: DailySalesArchive =
                serde_json::from_str(archive.get(old_day).unwrap().unwrap().value()).unwrap();
            assert_eq!(saved.coin_total, 17);
            assert_eq!(saved.coin_transactions, 1);
            assert_eq!(saved.per_vendo.get(&vendo_id).unwrap().coin_total, 17);
            assert_eq!(saved.per_vendo.get(&vendo_id).unwrap().transactions, 1);
        }

        // Re-running maintenance must not add the same archived amount twice.
        let second = archive_and_prune_expired_coin_transactions_inner(now).unwrap();
        assert_eq!(second.archived_transactions, 0);
        let read_txn = get_db().begin_read().unwrap();
        let archive = read_txn.open_table(VENDO_SALES_ARCHIVE_TABLE).unwrap();
        let saved: DailySalesArchive =
            serde_json::from_str(archive.get(old_day).unwrap().unwrap().value()).unwrap();
        assert_eq!(saved.coin_total, 17);
        assert_eq!(saved.coin_transactions, 1);
    }
}
