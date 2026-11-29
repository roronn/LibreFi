
#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::db::{
        current_timestamp, generate_secure_id, get_db, VENDO_PAYMENT_DEDUP_TABLE,
        VENDO_TRANSACTIONS_TABLE,
    };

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
                transactions.insert(old_key.as_str(), serde_json::to_string(&old_transaction).unwrap().as_str()).unwrap();
                transactions.insert(recent_key.as_str(), serde_json::to_string(&recent_transaction).unwrap().as_str()).unwrap();
            }
            write_txn.commit().unwrap();
        }

        let first = archive_and_prune_expired_coin_transactions(now).unwrap();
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
            let saved: DailySalesArchive = serde_json::from_str(
                archive.get(old_day).unwrap().unwrap().value()
            ).unwrap();
            assert_eq!(saved.coin_total, 17);
            assert_eq!(saved.coin_transactions, 1);
            assert_eq!(saved.per_vendo.get(&vendo_id).unwrap().coin_total, 17);
            assert_eq!(saved.per_vendo.get(&vendo_id).unwrap().transactions, 1);
        }

        // Re-running maintenance must not add the same archived amount twice.
        let second = archive_and_prune_expired_coin_transactions(now).unwrap();
        assert_eq!(second.archived_transactions, 0);
        let read_txn = get_db().begin_read().unwrap();
        let archive = read_txn.open_table(VENDO_SALES_ARCHIVE_TABLE).unwrap();
        let saved: DailySalesArchive = serde_json::from_str(
            archive.get(old_day).unwrap().unwrap().value()
        ).unwrap();
        assert_eq!(saved.coin_total, 17);
        assert_eq!(saved.coin_transactions, 1);
    }
}
