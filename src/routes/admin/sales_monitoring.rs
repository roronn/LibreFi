use super::auth::parse_admin_payload;
use crate::network::server::Server;
use crate::utils::db::{
    get_db, Vendo, VendoTransaction, Voucher, VENDOS_TABLE, VENDO_TRANSACTIONS_TABLE,
    VENDO_SALES_ARCHIVE_TABLE, VOUCHERS_TABLE,
};
use redb::{ReadableDatabase, ReadableTable};
use crate::utils::sales_retention::{archive_and_prune_expired_coin_transactions, DailySalesArchive};
use serde::Serialize;
use std::collections::BTreeMap;

const PH_OFFSET_SECONDS: u64 = 8 * 60 * 60;
const HISTORY_LIMIT: usize = 50;

#[derive(Serialize, Default, Clone)]
struct DailyTotal {
    date: String,
    coin: f64,
    voucher: f64,
    total: f64,
}

#[derive(Serialize, Default, Clone)]
struct MonthlyTotal {
    month: String,
    coin: f64,
    voucher: f64,
    total: f64,
}

#[derive(Serialize, Default)]
struct VendoTotal {
    vendo_id: String,
    name: String,
    enabled: bool,
    online: bool,
    coin_sales: f64,
    transactions: u64,
    total_sales: f64,
}

#[derive(Serialize)]
struct HistoryItem {
    transaction_id: String,
    date_time: String,
    source: &'static str,
    vendo_name: String,
    amount: f64,
    status: String,
}

#[derive(Clone, Copy)]
struct LocalDate {
    year: i64,
    month: u32,
    day: u32,
}

fn civil_from_days(days: i64) -> LocalDate {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += if month <= 2 { 1 } else { 0 };
    LocalDate { year, month: month as u32, day: day as u32 }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = year - if month <= 2 { 1 } else { 0 };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month = month as i64;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn date_string(days: i64) -> String {
    let date = civil_from_days(days);
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

fn date_time_string(timestamp: u64) -> String {
    let local = timestamp.saturating_add(PH_OFFSET_SECONDS);
    let days = (local / 86_400) as i64;
    let seconds = local % 86_400;
    let date = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        date.year, date.month, date.day,
        seconds / 3_600, (seconds % 3_600) / 60, seconds % 60
    )
}

fn period_start_day(period: &str, today: LocalDate, today_days: i64) -> i64 {
    if period == "week" {
        // 1970-01-01 was Thursday; convert to Monday-based weekday.
        today_days - (today_days + 3).rem_euclid(7)
    } else {
        days_from_civil(today.year, today.month, 1)
    }
}

fn json_error(res: &mut crate::network::server::Response, status: u16, message: &str) {
    res.status = status;
    res.body = serde_json::json!({"ok": false, "error": message}).to_string().into_bytes();
    res.content_type = "application/json".to_string();
}

pub fn handle_sales_monitoring(server: &mut Server) {
    server.get("/api/admin/sales-monitoring", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }

        let period = req
            .query
            .split('&')
            .find_map(|parameter| parameter.strip_prefix("period="))
            .filter(|value| *value == "week" || *value == "month")
            .unwrap_or("month");

        let now = crate::utils::db::current_timestamp();
        let local_now = now.saturating_add(PH_OFFSET_SECONDS);
        let today_days = (local_now / 86_400) as i64;
        let today = civil_from_days(today_days);
        let selected_start = period_start_day(period, today, today_days);
        let current_month_index = today.year * 12 + today.month as i64 - 1;
        let mut monthly_sales = BTreeMap::<i64, MonthlyTotal>::new();
        for month_index in (current_month_index - 3)..=current_month_index {
            let year = month_index.div_euclid(12);
            let month = month_index.rem_euclid(12) + 1;
            monthly_sales.insert(month_index, MonthlyTotal {
                month: format!("{:04}-{:02}", year, month),
                ..MonthlyTotal::default()
            });
        }

        // Run bounded retention maintenance on dashboard refresh as well as startup.
        // Failure is logged and leaves detailed records intact for this report.
        if let Err(error) = archive_and_prune_expired_coin_transactions(now) {
            eprintln!("Sales retention maintenance failed; preserving detailed records: {}", error);
        }
        let month_start = days_from_civil(today.year, today.month, 1);

        let db = get_db();
        let read_txn = match db.begin_read() {
            Ok(txn) => txn,
            Err(_) => {
                json_error(res, 500, "Could not read sales records");
                return;
            }
        };

        let vendos: Vec<Vendo> = match read_txn.open_table(VENDOS_TABLE) {
            Ok(table) => table.iter().map_err(|_| ()).and_then(|iter| {
                iter.map(|entry| {
                    let (_, value) = entry.map_err(|_| ())?;
                    serde_json::from_str::<Vendo>(value.value()).map_err(|_| ())
                }).collect()
            }).unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let online_ids = crate::routes::ws::state::list_online_vendo_ids();
        let mut vendo_totals = BTreeMap::<String, VendoTotal>::new();
        let mut vendo_names = BTreeMap::<String, String>::new();
        for vendo in vendos {
            vendo_names.insert(vendo.vendo_id.clone(), vendo.name.clone());
            vendo_totals.insert(vendo.vendo_id.clone(), VendoTotal {
                vendo_id: vendo.vendo_id.clone(),
                name: vendo.name,
                enabled: vendo.enabled,
                online: online_ids.contains(&vendo.vendo_id),
                ..VendoTotal::default()
            });
        }

        let mut daily = BTreeMap::<i64, DailyTotal>::new();
        let mut coin_today = 0.0;
        let mut voucher_today = 0.0;
        let mut coin_month = 0.0;
        let mut voucher_month = 0.0;
        let mut coin_selected = 0.0;
        let mut voucher_selected = 0.0;
        let mut archived_coin_total = 0.0;
        let mut archived_coin_transactions = 0u64;
        let mut coin_all_time = 0.0;
        let mut voucher_all_time = 0.0;
        let mut history = Vec::<(u64, HistoryItem)>::new();


        // Load compact historical coin aggregates. These cover only dates whose
        // detailed coin rows were atomically archived and pruned.
        if let Ok(table) = read_txn.open_table(VENDO_SALES_ARCHIVE_TABLE) {
            if let Ok(iter) = table.iter() {
                for entry in iter {
                    let Ok((key, value)) = entry else { continue };
                    let Ok(archive) = serde_json::from_str::<DailySalesArchive>(value.value()) else { continue };
                    if archive.day != key.value() { continue; }
                    archived_coin_total += archive.coin_total as f64;
                    archived_coin_transactions = archived_coin_transactions.saturating_add(archive.coin_transactions);
                    let archived_date = civil_from_days(archive.day as i64);
                    let archived_month_index = archived_date.year * 12 + archived_date.month as i64 - 1;
                    if let Some(month) = monthly_sales.get_mut(&archived_month_index) {
                        month.coin += archive.coin_total as f64;
                        month.total += archive.coin_total as f64;
                    }
                }
            }
        }

        if let Ok(table) = read_txn.open_table(VENDO_TRANSACTIONS_TABLE) {
            if let Ok(iter) = table.iter() {
                for entry in iter {
                    let Ok((_, value)) = entry else { continue };
                    let Ok(transaction) = serde_json::from_str::<VendoTransaction>(value.value()) else { continue };
                    if transaction.status != "credited" { continue; }
                    let day = transaction.received_at.saturating_add(PH_OFFSET_SECONDS) / 86_400;
                    let day = day as i64;
                    let amount = transaction.amount as f64;
                    coin_all_time += amount;
                    if day == today_days { coin_today += amount; }
                    if day >= month_start && day <= today_days { coin_month += amount; }
                    let date = civil_from_days(day);
                    if let Some(month) = monthly_sales.get_mut(&(date.year * 12 + date.month as i64 - 1)) {
                        month.coin += amount;
                        month.total += amount;
                    }
                    if day >= selected_start && day <= today_days {
                        coin_selected += amount;
                        let daily_total = daily.entry(day).or_insert_with(|| DailyTotal { date: date_string(day), ..DailyTotal::default() });
                        daily_total.coin += amount;
                        daily_total.total += amount;
                        if let Some(total) = vendo_totals.get_mut(&transaction.vendo_id) {
                            total.coin_sales += amount;
                            total.total_sales += amount;
                            total.transactions += 1;
                        }
                        let name = vendo_names.get(&transaction.vendo_id).cloned().unwrap_or_else(|| "Unknown vendo".to_string());
                        history.push((transaction.received_at, HistoryItem {
                            transaction_id: format!("coin:{}:{}", transaction.vendo_id, transaction.event_id),
                            date_time: date_time_string(transaction.received_at),
                            source: "coin",
                            vendo_name: name,
                            amount,
                            status: transaction.status,
                        }));
                    }
                }
            }
        }

        if let Ok(table) = read_txn.open_table(VOUCHERS_TABLE) {
            if let Ok(iter) = table.iter() {
                for entry in iter {
                    let Ok((key, value)) = entry else { continue };
                    let Ok(voucher) = serde_json::from_str::<Voucher>(value.value()) else { continue };
                    let Some(redeemed_at) = voucher.redeemed_at else { continue };
                    if !voucher.used || !voucher.price.is_finite() || voucher.price <= 0.0 { continue; }
                    let day = (redeemed_at.saturating_add(PH_OFFSET_SECONDS) / 86_400) as i64;
                    let amount = voucher.price;
                    voucher_all_time += amount;
                    if day == today_days { voucher_today += amount; }
                    if day >= month_start && day <= today_days { voucher_month += amount; }
                    let date = civil_from_days(day);
                    if let Some(month) = monthly_sales.get_mut(&(date.year * 12 + date.month as i64 - 1)) {
                        month.voucher += amount;
                        month.total += amount;
                    }
                    if day >= selected_start && day <= today_days {
                        voucher_selected += amount;
                        let daily_total = daily.entry(day).or_insert_with(|| DailyTotal { date: date_string(day), ..DailyTotal::default() });
                        daily_total.voucher += amount;
                        daily_total.total += amount;
                        history.push((redeemed_at, HistoryItem {
                            transaction_id: format!("voucher:{}", key.value()),
                            date_time: date_time_string(redeemed_at),
                            source: "voucher",
                            vendo_name: "Unassigned".to_string(),
                            amount,
                            status: "redeemed".to_string(),
                        }));
                    }
                }
            }
        }

        history.sort_by(|a, b| b.0.cmp(&a.0));
        let transactions: Vec<HistoryItem> = history.into_iter().take(HISTORY_LIMIT).map(|(_, item)| item).collect();
        let mut daily_sales: Vec<DailyTotal> = daily.into_values().collect();
        // Include zero-sales days so the daily report is a continuous calendar period.
        let day_count = today_days.saturating_sub(selected_start).saturating_add(1).clamp(0, 32);
        if day_count > 0 {
            let mut complete = Vec::with_capacity(day_count as usize);
            for day in selected_start..=today_days {
                complete.push(daily_sales.iter().find(|item| item.date == date_string(day)).cloned().unwrap_or_else(|| DailyTotal {
                    date: date_string(day), ..DailyTotal::default()
                }));
            }
            daily_sales = complete;
        }

        let mut vendo_sales: Vec<VendoTotal> = vendo_totals.into_values().collect();
        vendo_sales.sort_by(|a, b| b.total_sales.partial_cmp(&a.total_sales).unwrap_or(std::cmp::Ordering::Equal));
        let highest_earning_vendo = vendo_sales.iter().find(|item| item.total_sales > 0.0)
            .map(|item| serde_json::json!({"vendo_id": item.vendo_id, "name": item.name, "sales": item.total_sales}));

        let selected_total = coin_selected + voucher_selected;
        let total_today = coin_today + voucher_today;
        let total_month = coin_month + voucher_month;

        res.status = 200;
        res.body = serde_json::json!({
            "ok": true,
            "period": period,
            "currency": "PHP",
            "totals": {
                "selected_period": selected_total,
                "today": total_today,
                "month": total_month,
                "coin_selected_period": coin_selected,
                "voucher_selected_period": voucher_selected,
                "coin_today": coin_today,
                "voucher_today": voucher_today,
                "coin_month": coin_month,
                "voucher_month": voucher_month,
                "archived_coin": archived_coin_total,
                "archived_coin_transactions": archived_coin_transactions,
                "all_time_coin": archived_coin_total + coin_all_time,
                "all_time_voucher": voucher_all_time,
                "all_time_total": archived_coin_total + coin_all_time + voucher_all_time
            },
            "monthly_sales": monthly_sales.into_values().collect::<Vec<_>>(),
            "daily_sales": daily_sales,
            "per_vendo": vendo_sales,
            "highest_earning_vendo": highest_earning_vendo,
            "transactions": transactions,
            "transaction_limit": HISTORY_LIMIT
        }).to_string().into_bytes();
        res.content_type = "application/json".to_string();
    });
}
