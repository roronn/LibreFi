use crate::network::server::Server;
use crate::utils::db::{
    RATES_TABLE, credit_validity_enabled, credit_validity_multiplier_tenths, get_db,
};
use redb::{ReadableDatabase, ReadableTable};

fn sort_rates_by_price(rows: &mut [serde_json::Value]) {
    rows.sort_by(|a, b| {
        let price = |row: &serde_json::Value| {
            row.get("rate")
                .and_then(|rate| rate.get("price"))
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(f64::INFINITY)
        };
        let id = |row: &serde_json::Value| {
            row.get("id")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(u64::MAX)
        };

        price(a).total_cmp(&price(b)).then_with(|| id(a).cmp(&id(b)))
    });
}

pub fn rates(server: &mut Server) {
    server.get("/api/rates", |_req, res| {
        let db = get_db();
        let read_txn = db.begin_read().unwrap();
        let table = read_txn.open_table(RATES_TABLE).unwrap();
        let mut rows: Vec<serde_json::Value> = Vec::new();
        for item in table.iter().unwrap() {
            let (key, value) = item.unwrap();
            let id = key.value();
            let mut rate: serde_json::Value =
                serde_json::from_str(value.value()).unwrap_or(serde_json::Value::Null);
            if let Some(object) = rate.as_object_mut() {
                object.entry("max_users").or_insert(serde_json::json!(1));
            }
            rows.push(serde_json::json!({ "id": id, "rate": rate }));
        }
        sort_rates_by_price(&mut rows);

        res.status = 200;
        res.body = serde_json::json!({
            "count": rows.len(), "rows": rows,
            "credit_validity_enabled": credit_validity_enabled(),
            "credit_validity_multiplier_tenths": credit_validity_multiplier_tenths()
        })
        .to_string()
        .into_bytes();
        res.content_type = String::from("application/json");
    });
}

#[cfg(test)]
mod tests {
    use super::sort_rates_by_price;
    use serde_json::json;

    #[test]
    fn rates_are_sorted_by_ascending_price_then_id() {
        let mut rows = vec![
            json!({ "id": 1, "rate": { "price": 5.0 } }),
            json!({ "id": 3, "rate": { "price": 3.0 } }),
            json!({ "id": 4, "rate": { "price": 3.0 } }),
            json!({ "id": 2, "rate": { "price": 1.0 } }),
        ];

        sort_rates_by_price(&mut rows);

        let ids: Vec<u64> = rows
            .iter()
            .map(|row| row["id"].as_u64().unwrap())
            .collect();
        assert_eq!(ids, vec![2, 3, 4, 1]);
    }
}
