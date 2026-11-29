use crate::utils::db::{
    backfill_vendo_payment_dedup_index, get_db, VENDO_SALES_ARCHIVE_TABLE,
    VENDO_TRANSACTIONS_TABLE, VendoTransaction,
};
use redb::{ReadableDatabase, ReadableTable};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SALES_DETAIL_RETENTION_SECONDS: u64 = 120 * 24 * 60 * 60;
const PH_OFFSET_SECONDS: u64 = 8 * 60 * 60;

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

            let vendo = daily.per_vendo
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
                addition.coin_transactions = addition.coin_transactions.saturating_add(previous.coin_transactions);
                for (vendo_id, previous_vendo) in previous.per_vendo {
                    let current = addition.per_vendo
                        .entry(vendo_id)
                        .or_insert_with(ArchivedVendoSales::default);
                    current.coin_total = current.coin_total.saturating_add(previous_vendo.coin_total);
                    current.transactions = current.transactions.saturating_add(previous_vendo.transactions);
                }
            }

            let json = serde_json::to_string(&addition).map_err(|e| e.to_string())?;
            archive.insert(day, json.as_str()).map_err(|e| e.to_string())?;
        }
    }

    if !remove_keys.is_empty() {
        let mut transactions = write_txn
            .open_table(VENDO_TRANSACTIONS_TABLE)
            .map_err(|e| e.to_string())?;
        for key in &remove_keys {
            transactions.remove(key.as_str()).map_err(|e| e.to_string())?;
        }
    }

    write_txn.commit().map_err(|e| e.to_string())?;

    Ok(SalesRetentionResult {
        archived_transactions: remove_keys.len(),
        archived_days,
    })
}
