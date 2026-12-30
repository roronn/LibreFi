use crate::utils::customer_identity::{
    CUSTOMER_BROWSER_DEVICE_KEYS_TABLE, CUSTOMER_DEVICE_KEYS_TABLE,
};
use crate::utils::db::{
    BROWSER_TOKENS_TABLE, CUSTOMERS_TABLE, Customer, DEVICE_SESSIONS_TABLE, SESSIONS_TABLE,
    Session, VENDO_RESERVATIONS_TABLE, VOUCHERS_TABLE, VendoReservation, Voucher, get_db,
};
use redb::ReadableTable;
pub const USED_SESSION_RETENTION_SECONDS: u64 = 4 * 30 * 24 * 60 * 60;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomerCleanupResult {
    pub deleted_sessions: usize,
    pub deleted_used_vouchers: usize,
    pub sanitized_used_voucher_sales: usize,
    pub deleted_browser_tokens: usize,
    pub deleted_device_links: usize,
    pub deleted_customer_device_keys: usize,
    pub deleted_customers: usize,
    pub deleted_reservations: usize,
}

/// Removes inactive session identity records and used vouchers after 120 days.
/// A voucher is deleted only when its own redemption timestamp is at least 120
/// days old and its linked session is stale, missing, or no longer linked.
/// Active connected non-paused sessions and unused vouchers are protected.
/// Remove financial/reporting fields from an old used voucher while retaining
/// the code-to-session association required by device recovery.
fn strip_expired_voucher_sales_details(voucher: &mut Voucher) {
    voucher.price = 0.0;
    voucher.time = 0;
    voucher.created_at = None;
    voucher.pdf_download_count = 0;
}

/// Legacy used vouchers without a redemption timestamp are conservatively
/// treated as recovery-protected. Do not infer their age from created_at:
/// older databases may not have reliable redemption metadata.
fn voucher_protects_recovery_session(voucher: &Voucher, cutoff: u64) -> bool {
    voucher.used
        && voucher
            .redeemed_at
            .is_none_or(|redeemed_at| redeemed_at > cutoff)
}

fn customer_device_key_is_stale(
    record_json: &str,
    stale_ids: &std::collections::HashSet<String>,
) -> Result<bool, String> {
    let record: serde_json::Value =
        serde_json::from_str(record_json).map_err(|error| error.to_string())?;
    let session_id = record
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "Customer device key has no valid session_id".to_string())?;
    Ok(stale_ids.contains(session_id))
}

pub fn cleanup_stale_customer_sessions(now: u64) -> Result<CustomerCleanupResult, String> {
    cleanup_stale_customer_sessions_with_db(get_db(), now)
}

fn cleanup_stale_customer_sessions_with_db(
    db: &redb::Database,
    now: u64,
) -> Result<CustomerCleanupResult, String> {
    let cutoff = now.saturating_sub(USED_SESSION_RETENTION_SECONDS);
    let write_txn = db.begin_write().map_err(|e| e.to_string())?;

    // A recently redeemed (or legacy undated) recovery voucher protects its
    // linked session even if the session's accounting timestamp is old.
    let recovery_protected_session_ids = {
        let vouchers = write_txn
            .open_table(VOUCHERS_TABLE)
            .map_err(|e| e.to_string())?;
        vouchers
            .iter()
            .map_err(|e| e.to_string())?
            .map(|entry| {
                let (_key, value) = entry.map_err(|e| e.to_string())?;
                let voucher: Voucher =
                    serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
                Ok(if voucher_protects_recovery_session(&voucher, cutoff) {
                    voucher.session_id.clone()
                } else {
                    None
                })
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .flatten()
            .collect::<std::collections::HashSet<_>>()
    };

    let stale_session_candidates = {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;
        sessions
            .iter()
            .map_err(|e| e.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|e| e.to_string())?;
                let session: Session =
                    serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
                // Older records deserialize with last_activity_at = 0. Fall back
                // to their accounting timestamp until their first status lookup
                // performs the one-time migration.
                let last_activity_at = if session.last_activity_at == 0 {
                    session.last_accounted_at
                } else {
                    session.last_activity_at
                };
                let inactive_for_four_months = last_activity_at <= cutoff;
                let connected_and_running = session.wifi_connected && !session.paused;
                let recovery_protected = recovery_protected_session_ids.contains(key.value());
                Ok(
                    if inactive_for_four_months && !connected_and_running && !recovery_protected {
                        Some(key.value().to_string())
                    } else {
                        None
                    },
                )
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    };

    // A vendo may still have payment events durably queued on its controller.
    // Never delete the matching session while that reservation exists. Mark it
    // closing so the controller shuts the acceptor, drains its queue, and
    // explicitly acknowledges RESERVATION_DRAINED. A later weekly cleanup can
    // remove the now-unreserved stale session.
    let (stale_session_ids, _reservations_marked_closing) = {
        let mut reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|e| e.to_string())?;
        let mut protected_session_ids = std::collections::HashSet::new();
        let mut updates = Vec::new();

        for entry in reservations.iter().map_err(|e| e.to_string())? {
            let (key, value) = entry.map_err(|e| e.to_string())?;
            let mut reservation: VendoReservation =
                serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
            if stale_session_candidates.contains(&reservation.session_id) {
                protected_session_ids.insert(reservation.session_id.clone());
                if !reservation.closing {
                    reservation.closing = true;
                    updates.push((key.value().to_string(), reservation));
                }
            }
        }

        for (vendo_id, reservation) in &updates {
            let encoded = serde_json::to_string(reservation).map_err(|e| e.to_string())?;
            reservations
                .insert(vendo_id.as_str(), encoded.as_str())
                .map_err(|e| e.to_string())?;
        }

        let stale = stale_session_candidates
            .into_iter()
            .filter(|session_id| !protected_session_ids.contains(session_id))
            .collect::<Vec<_>>();
        (stale, updates.len())
    };

    let stale_ids: std::collections::HashSet<String> = stale_session_ids.iter().cloned().collect();
    let existing_session_ids = {
        let sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;
        sessions
            .iter()
            .map_err(|e| e.to_string())?
            .map(|entry| {
                let (key, _value) = entry.map_err(|e| e.to_string())?;
                Ok(key.value().to_string())
            })
            .collect::<Result<std::collections::HashSet<_>, String>>()?
    };

    let (voucher_keys, voucher_sales_updates) = {
        let vouchers = write_txn
            .open_table(VOUCHERS_TABLE)
            .map_err(|e| e.to_string())?;
        let mut delete_keys = Vec::new();
        let mut sales_updates = Vec::new();
        for entry in vouchers.iter().map_err(|e| e.to_string())? {
            let (key, value) = entry.map_err(|e| e.to_string())?;
            let mut voucher: Voucher =
                serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
            let linked_to_stale_session = voucher
                .session_id
                .as_ref()
                .is_some_and(|session_id| stale_ids.contains(session_id));
            let linked_session_missing = voucher
                .session_id
                .as_ref()
                .is_some_and(|session_id| !existing_session_ids.contains(session_id));
            let old_redemption = voucher.used
                && voucher
                    .redeemed_at
                    .is_some_and(|redeemed_at| redeemed_at <= cutoff);
            let session_no_longer_needed =
                linked_to_stale_session || linked_session_missing || voucher.session_id.is_none();

            if old_redemption && session_no_longer_needed {
                delete_keys.push(key.value().to_string());
            } else if old_redemption {
                // Keep only the minimum fields needed to authenticate recovery.
                // The sales endpoint uses price and redeemed_at; zeroing the
                // price removes this old redemption from all financial reports.
                strip_expired_voucher_sales_details(&mut voucher);
                let updated = serde_json::to_string(&voucher).map_err(|e| e.to_string())?;
                sales_updates.push((key.value().to_string(), updated));
            }
        }
        (delete_keys, sales_updates)
    };

    let browser_token_keys = {
        let tokens = write_txn
            .open_table(BROWSER_TOKENS_TABLE)
            .map_err(|e| e.to_string())?;
        tokens
            .iter()
            .map_err(|e| e.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|e| e.to_string())?;
                Ok(if stale_ids.contains(value.value()) {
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

    let device_keys = {
        let devices = write_txn
            .open_table(DEVICE_SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;
        devices
            .iter()
            .map_err(|e| e.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|e| e.to_string())?;
                Ok(if stale_ids.contains(value.value()) {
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

    // Public-key identity records are separate from legacy MAC links.
    // Remove them only with their stale session so active/recoverable devices
    // keep their registered identity and can still authenticate.
    let customer_device_key_hashes = {
        let keys = write_txn
            .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
            .map_err(|e| e.to_string())?;
        keys.iter()
            .map_err(|e| e.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|e| e.to_string())?;
                Ok(
                    if customer_device_key_is_stale(value.value(), &stale_ids)? {
                        Some(key.value().to_string())
                    } else {
                        None
                    },
                )
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    };

    // Browser-token -> device-key links must be removed whenever either
    // side is deleted, otherwise stale mappings accumulate and can point at
    // identities that no longer exist.
    let browser_device_mapping_keys = {
        let mappings = write_txn
            .open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
            .map_err(|e| e.to_string())?;
        mappings
            .iter()
            .map_err(|e| e.to_string())?
            .map(|entry| {
                let (token_hash, key_hash) = entry.map_err(|e| e.to_string())?;
                Ok(
                    if browser_token_keys
                        .iter()
                        .any(|key| key.as_str() == token_hash.value())
                        || customer_device_key_hashes
                            .iter()
                            .any(|key| key.as_str() == key_hash.value())
                    {
                        Some(token_hash.value().to_string())
                    } else {
                        None
                    },
                )
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    };

    let customer_keys = {
        let customers = write_txn
            .open_table(CUSTOMERS_TABLE)
            .map_err(|e| e.to_string())?;
        customers
            .iter()
            .map_err(|e| e.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|e| e.to_string())?;
                let customer: Customer =
                    serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
                Ok(if stale_ids.contains(&customer.active_session_id) {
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

    let reservation_keys = {
        let reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|e| e.to_string())?;
        reservations
            .iter()
            .map_err(|e| e.to_string())?
            .map(|entry| {
                let (key, value) = entry.map_err(|e| e.to_string())?;
                let reservation: VendoReservation =
                    serde_json::from_str(value.value()).map_err(|e| e.to_string())?;
                Ok(if stale_ids.contains(&reservation.session_id) {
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
        let mut sessions = write_txn
            .open_table(SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;
        for key in &stale_session_ids {
            sessions.remove(key.as_str()).map_err(|e| e.to_string())?;
        }
    }
    {
        let mut vouchers = write_txn
            .open_table(VOUCHERS_TABLE)
            .map_err(|e| e.to_string())?;
        for (key, json) in &voucher_sales_updates {
            vouchers
                .insert(key.as_str(), json.as_str())
                .map_err(|e| e.to_string())?;
        }
        for key in &voucher_keys {
            vouchers.remove(key.as_str()).map_err(|e| e.to_string())?;
        }
    }
    {
        let mut tokens = write_txn
            .open_table(BROWSER_TOKENS_TABLE)
            .map_err(|e| e.to_string())?;
        for key in &browser_token_keys {
            tokens.remove(key.as_str()).map_err(|e| e.to_string())?;
        }
    }
    {
        let mut devices = write_txn
            .open_table(DEVICE_SESSIONS_TABLE)
            .map_err(|e| e.to_string())?;
        for key in &device_keys {
            devices.remove(key.as_str()).map_err(|e| e.to_string())?;
        }
    }
    {
        let mut mappings = write_txn
            .open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE)
            .map_err(|e| e.to_string())?;
        for key in &browser_device_mapping_keys {
            mappings.remove(key.as_str()).map_err(|e| e.to_string())?;
        }
    }
    {
        let mut keys = write_txn
            .open_table(CUSTOMER_DEVICE_KEYS_TABLE)
            .map_err(|e| e.to_string())?;
        for key in &customer_device_key_hashes {
            keys.remove(key.as_str()).map_err(|e| e.to_string())?;
        }
    }
    {
        let mut customers = write_txn
            .open_table(CUSTOMERS_TABLE)
            .map_err(|e| e.to_string())?;
        for key in &customer_keys {
            customers.remove(key.as_str()).map_err(|e| e.to_string())?;
        }
    }
    {
        let mut reservations = write_txn
            .open_table(VENDO_RESERVATIONS_TABLE)
            .map_err(|e| e.to_string())?;
        for key in &reservation_keys {
            reservations
                .remove(key.as_str())
                .map_err(|e| e.to_string())?;
        }
    }

    write_txn.commit().map_err(|e| e.to_string())?;

    Ok(CustomerCleanupResult {
        deleted_sessions: stale_session_ids.len(),
        deleted_used_vouchers: voucher_keys.len(),
        sanitized_used_voucher_sales: voucher_sales_updates.len(),
        deleted_browser_tokens: browser_token_keys.len(),
        deleted_device_links: device_keys.len(),
        deleted_customer_device_keys: customer_device_key_hashes.len(),
        deleted_customers: customer_keys.len(),
        deleted_reservations: reservation_keys.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        CUSTOMER_BROWSER_DEVICE_KEYS_TABLE, CUSTOMER_DEVICE_KEYS_TABLE,
        USED_SESSION_RETENTION_SECONDS, cleanup_stale_customer_sessions_with_db,
        customer_device_key_is_stale, strip_expired_voucher_sales_details,
        voucher_protects_recovery_session,
    };
    use crate::utils::db::{VendoReservation, Voucher};
    use std::collections::HashSet;

    #[test]
    fn database_cleanup_preserves_legacy_recovery_and_removes_old_stale_voucher() {
        use crate::utils::db::{
            BROWSER_TOKENS_TABLE, CUSTOMERS_TABLE, DEVICE_SESSIONS_TABLE, SESSIONS_TABLE, Session,
            VENDO_RESERVATIONS_TABLE, VOUCHERS_TABLE,
        };
        use redb::{Database, ReadableDatabase};
        use std::time::{SystemTime, UNIX_EPOCH};

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("librefi-customer-cleanup-{unique}.redb"));
        let db = Database::create(&path).expect("create isolated cleanup database");

        let now = USED_SESSION_RETENTION_SECONDS * 2 + 100;
        let stale_session = |name: &str| {
            let mut session = Session::new(name.to_string(), "127.0.0.1".to_string(), 1);
            session.last_accounted_at = now;
            session.last_activity_at = 1;
            session.paused = true;
            session.wifi_connected = false;
            session
        };

        let legacy_session = stale_session("Legacy recovery customer");
        let old_session = stale_session("Old voucher customer");
        let drain_session = stale_session("Pending payment drain customer");
        let mut retained_session = Session::new(
            "Recovery customer with old sales data".to_string(),
            "127.0.0.1".to_string(),
            now,
        );
        // Recent meaningful activity protects the session even if accounting
        // timestamps are changed by repeated status polling.
        retained_session.last_accounted_at = now.saturating_add(USED_SESSION_RETENTION_SECONDS);
        retained_session.last_activity_at = now;
        let legacy_voucher = Voucher {
            code: "legacy1".to_string(),
            price: 25.0,
            time: 3600,
            used: true,
            max_devices: 1,
            customer_id: None,
            pdf_download_count: 0,
            created_at: Some(1),
            session_id: Some("legacy-session".to_string()),
            redeemed_at: None,
            voucher_reference: None,
        };
        let old_voucher = Voucher {
            code: "old001".to_string(),
            price: 10.0,
            time: 1800,
            used: true,
            max_devices: 1,
            customer_id: None,
            pdf_download_count: 0,
            created_at: Some(1),
            session_id: Some("old-session".to_string()),
            redeemed_at: Some(1),
            voucher_reference: None,
        };
        let retained_voucher = Voucher {
            code: "retain1".to_string(),
            price: 15.0,
            time: 2400,
            used: true,
            max_devices: 2,
            customer_id: Some("customer-retained".to_string()),
            pdf_download_count: 4,
            created_at: Some(1),
            session_id: Some("retained-session".to_string()),
            redeemed_at: Some(1),
            voucher_reference: Some("VCH-RETAINED".to_string()),
        };

        {
            let txn = db.begin_write().unwrap();
            {
                let mut sessions = txn.open_table(SESSIONS_TABLE).unwrap();
                sessions
                    .insert(
                        "legacy-session",
                        serde_json::to_string(&legacy_session).unwrap().as_str(),
                    )
                    .unwrap();
                sessions
                    .insert(
                        "old-session",
                        serde_json::to_string(&old_session).unwrap().as_str(),
                    )
                    .unwrap();
                sessions
                    .insert(
                        "drain-session",
                        serde_json::to_string(&drain_session).unwrap().as_str(),
                    )
                    .unwrap();
                sessions
                    .insert(
                        "retained-session",
                        serde_json::to_string(&retained_session).unwrap().as_str(),
                    )
                    .unwrap();
            }
            {
                let mut vouchers = txn.open_table(VOUCHERS_TABLE).unwrap();
                vouchers
                    .insert(
                        "legacy1",
                        serde_json::to_string(&legacy_voucher).unwrap().as_str(),
                    )
                    .unwrap();
                vouchers
                    .insert(
                        "old001",
                        serde_json::to_string(&old_voucher).unwrap().as_str(),
                    )
                    .unwrap();
                vouchers
                    .insert(
                        "retain1",
                        serde_json::to_string(&retained_voucher).unwrap().as_str(),
                    )
                    .unwrap();
            }
            {
                let mut tokens = txn.open_table(BROWSER_TOKENS_TABLE).unwrap();
                tokens.insert("stale-token-hash", "old-session").unwrap();
            }
            txn.open_table(DEVICE_SESSIONS_TABLE).unwrap();
            {
                let mut keys = txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE).unwrap();
                keys.insert("stale-key-hash", r#"{"session_id":"old-session"}"#)
                    .unwrap();
            }
            {
                let mut mappings = txn.open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE).unwrap();
                mappings
                    .insert("stale-token-hash", "stale-key-hash")
                    .unwrap();
            }
            txn.open_table(CUSTOMERS_TABLE).unwrap();
            {
                let mut reservations = txn.open_table(VENDO_RESERVATIONS_TABLE).unwrap();
                let reservation = VendoReservation {
                    vendo_id: "drain-vendo".to_string(),
                    session_id: "drain-session".to_string(),
                    mac: String::new(),
                    reserved_at: 1,
                    closing: false,
                    coin_value_per_pulse: 1,
                    pulse_debounce_ms: 50,
                    pulse_batch_delay_ms: 200,
                };
                reservations
                    .insert(
                        "drain-vendo",
                        serde_json::to_string(&reservation).unwrap().as_str(),
                    )
                    .unwrap();
            }
            txn.commit().unwrap();
        }

        let result = cleanup_stale_customer_sessions_with_db(&db, now)
            .expect("cleanup should complete against isolated database");
        assert_eq!(result.deleted_sessions, 1);
        assert_eq!(result.deleted_used_vouchers, 1);
        assert_eq!(result.sanitized_used_voucher_sales, 1);

        {
            let txn = db.begin_read().unwrap();
            let sessions = txn.open_table(SESSIONS_TABLE).unwrap();
            assert!(sessions.get("legacy-session").unwrap().is_some());
            assert!(sessions.get("old-session").unwrap().is_none());
            let tokens = txn.open_table(BROWSER_TOKENS_TABLE).unwrap();
            assert!(tokens.get("stale-token-hash").unwrap().is_none());
            let keys = txn.open_table(CUSTOMER_DEVICE_KEYS_TABLE).unwrap();
            assert!(keys.get("stale-key-hash").unwrap().is_none());
            let mappings = txn.open_table(CUSTOMER_BROWSER_DEVICE_KEYS_TABLE).unwrap();
            assert!(mappings.get("stale-token-hash").unwrap().is_none());
            assert!(
                sessions.get("drain-session").unwrap().is_some(),
                "A stale session must remain while its vendo has an unacknowledged payment drain"
            );

            let reservations = txn.open_table(VENDO_RESERVATIONS_TABLE).unwrap();
            let retained_reservation: VendoReservation =
                serde_json::from_str(reservations.get("drain-vendo").unwrap().unwrap().value())
                    .unwrap();
            assert!(retained_reservation.closing);

            let vouchers = txn.open_table(VOUCHERS_TABLE).unwrap();
            let retained: Voucher =
                serde_json::from_str(vouchers.get("legacy1").unwrap().unwrap().value()).unwrap();
            assert!(retained.used);
            assert_eq!(retained.session_id.as_deref(), Some("legacy-session"));
            assert_eq!(retained.redeemed_at, None);
            assert!(vouchers.get("old001").unwrap().is_none());
            let sanitized: Voucher =
                serde_json::from_str(vouchers.get("retain1").unwrap().unwrap().value()).unwrap();
            assert_eq!(sanitized.price, 0.0);
            assert_eq!(sanitized.time, 0);
            assert_eq!(sanitized.created_at, None);
            assert_eq!(sanitized.pdf_download_count, 0);
            assert_eq!(sanitized.code, "retain1");
            assert!(sanitized.used);
            assert_eq!(sanitized.max_devices, 2);
            assert_eq!(sanitized.customer_id.as_deref(), Some("customer-retained"));
            assert_eq!(sanitized.session_id.as_deref(), Some("retained-session"));
            assert_eq!(sanitized.redeemed_at, Some(1));
            assert_eq!(sanitized.voucher_reference.as_deref(), Some("VCH-RETAINED"));
        }

        // Simulate the controller's RESERVATION_DRAINED acknowledgement.
        {
            let txn = db.begin_write().unwrap();
            txn.open_table(VENDO_RESERVATIONS_TABLE)
                .unwrap()
                .remove("drain-vendo")
                .unwrap();
            txn.commit().unwrap();
        }
        let after_drain = cleanup_stale_customer_sessions_with_db(&db, now)
            .expect("cleanup should remove the stale session after drain acknowledgement");
        assert_eq!(after_drain.deleted_sessions, 1);
        {
            let txn = db.begin_read().unwrap();
            let sessions = txn.open_table(SESSIONS_TABLE).unwrap();
            assert!(sessions.get("drain-session").unwrap().is_none());
        }

        drop(db);
        std::fs::remove_file(path).expect("remove isolated cleanup database");
    }

    #[test]
    fn expired_voucher_sales_fields_are_removed_without_breaking_recovery() {
        let mut voucher = Voucher {
            code: "abc123".to_string(),
            price: 25.0,
            time: 3600,
            used: true,
            max_devices: 2,
            customer_id: Some("customer-1".to_string()),
            pdf_download_count: 3,
            created_at: Some(1_700_000_000),
            session_id: Some("session-1".to_string()),
            redeemed_at: Some(1_700_000_100),
            voucher_reference: Some("VCHREF-123".to_string()),
        };

        strip_expired_voucher_sales_details(&mut voucher);

        assert_eq!(voucher.price, 0.0);
        assert_eq!(voucher.time, 0);
        assert_eq!(voucher.created_at, None);
        assert_eq!(voucher.pdf_download_count, 0);
        assert_eq!(voucher.code, "abc123");
        assert!(voucher.used);
        assert_eq!(voucher.max_devices, 2);
        assert_eq!(voucher.customer_id.as_deref(), Some("customer-1"));
        assert_eq!(voucher.session_id.as_deref(), Some("session-1"));
        assert_eq!(voucher.redeemed_at, Some(1_700_000_100));
        assert_eq!(voucher.voucher_reference.as_deref(), Some("VCHREF-123"));
    }

    #[test]
    fn customer_device_keys_are_removed_only_for_stale_sessions() {
        let stale = HashSet::from(["stale-session".to_string()]);
        let stale_record = r#"{"session_id":"stale-session","revoked_at":null}"#;
        let active_record = r#"{"session_id":"active-session","revoked_at":null}"#;

        assert!(customer_device_key_is_stale(stale_record, &stale).unwrap());
        assert!(!customer_device_key_is_stale(active_record, &stale).unwrap());
    }

    #[test]
    fn malformed_customer_device_key_record_aborts_cleanup_selection() {
        let stale = HashSet::from(["stale-session".to_string()]);
        assert!(customer_device_key_is_stale(r#"{"revoked_at":null}"#, &stale).is_err());
    }

    #[test]
    fn legacy_used_voucher_without_redemption_timestamp_protects_recovery() {
        let voucher: Voucher = serde_json::from_str(
            r#"{
                "code":"abc123",
                "price":25.0,
                "time":3600,
                "used":true,
                "max_devices":1,
                "customer_id":"customer-1",
                "pdf_download_count":0,
                "created_at":1700000000,
                "session_id":"session-1",
                "redeemed_at":null,
                "voucher_reference":null
            }"#,
        )
        .unwrap();

        assert!(voucher_protects_recovery_session(&voucher, 2_000_000_000));
    }

    #[test]
    fn recent_used_voucher_protects_recovery_but_old_dated_voucher_does_not() {
        let mut voucher: Voucher = serde_json::from_str(
            r#"{
                "code":"abc123",
                "price":25.0,
                "time":3600,
                "used":true,
                "max_devices":1,
                "customer_id":"customer-1",
                "pdf_download_count":0,
                "created_at":1700000000,
                "session_id":"session-1",
                "redeemed_at":1900000000,
                "voucher_reference":null
            }"#,
        )
        .unwrap();

        assert!(voucher_protects_recovery_session(&voucher, 1_899_999_999));
        assert!(!voucher_protects_recovery_session(&voucher, 1_900_000_000));
        voucher.used = false;
        assert!(!voucher_protects_recovery_session(&voucher, 1_900_000_000));
    }
}
