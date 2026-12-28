use crate::network::server::Server;
use crate::utils::db::{CONFIG_TABLE, get_db};
use redb::{ReadableDatabase, ReadableTable};
use serde_json::{Value, json};

use crate::routes::admin::auth::parse_admin_payload;

const DEFAULT_BRANDING: &str = r##"{
    "title": "//NetSnꝍpPisoWifi",
    "subtitle": "",
    "title_markup": "<h1 className='text-2xl font-extrabold tracking-tight'><span className='text-3xl text-yellow-400 font-black tracking-[-0.22em]'>//</span><span>NetSn<span className='text-3xl font-extrabold tracking-tight'>ꝍ</span>p</span><span className='ml-1'>PisoWifi</span></h1>",
    "subtitle_markup": "",
    "slash_color": "#facc15",
    "title_color": "#000000",
    "title_font_size": 24,
    "title_font_weight": 800,
    "title_letter_spacing": "-0.025em",
    "slash_font_size": 30,
    "slash_letter_spacing": "-0.22em",
    "subtitle_color": "#000000",
    "subtitle_font_size": 14,
    "subtitle_font_weight": 400
}"##;

fn default_branding() -> Value {
    serde_json::from_str(DEFAULT_BRANDING).expect("Default customer branding must be valid JSON")
}

fn load_branding() -> Value {
    let Ok(txn) = get_db().begin_read() else {
        return default_branding();
    };
    let Ok(table) = txn.open_table(CONFIG_TABLE) else {
        return default_branding();
    };
    table
        .get("customer_branding")
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_str(value.value()).ok())
        .unwrap_or_else(default_branding)
}

fn valid_color(value: &Value) -> bool {
    value.as_str().is_some_and(|color| {
        color.len() == 7
            && color.starts_with('#')
            && color[1..].bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

fn valid_number(value: &Value, min: u64, max: u64) -> bool {
    value
        .as_u64()
        .is_some_and(|number| (min..=max).contains(&number))
}

fn validate_branding(value: &Value) -> Result<Value, &'static str> {
    let defaults = default_branding();
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .ok_or("Title is required")?;
    let subtitle = value
        .get("subtitle")
        .and_then(Value::as_str)
        .ok_or("Subtitle must be text")?;
    if title.trim().is_empty() || title.chars().count() > 80 || title.chars().any(char::is_control)
    {
        return Err("Title must contain 1 to 80 printable characters");
    }
    if subtitle.chars().count() > 120 || subtitle.chars().any(char::is_control) {
        return Err("Subtitle must be 120 characters or fewer");
    }

    for field in ["slash_color", "title_color", "subtitle_color"] {
        if !valid_color(value.get(field).unwrap_or(&Value::Null)) {
            return Err("Colors must use six-digit hexadecimal values");
        }
    }
    for (field, min, max) in [
        ("title_font_size", 12, 48),
        ("slash_font_size", 18, 48),
        ("subtitle_font_size", 10, 32),
    ] {
        if !valid_number(value.get(field).unwrap_or(&Value::Null), min, max) {
            return Err("Font sizes are outside the allowed range");
        }
    }
    for (field, allowed) in [
        ("title_font_weight", &[600, 700, 800, 900][..]),
        ("subtitle_font_weight", &[400, 500, 600, 700, 800][..]),
    ] {
        let Some(weight) = value.get(field).and_then(Value::as_u64) else {
            return Err("Font weight is invalid");
        };
        if !allowed.contains(&weight) {
            return Err("Font weight is invalid");
        }
    }
    for (field, allowed) in [
        (
            "title_letter_spacing",
            &["-0.05em", "-0.025em", "0em", "0.025em", "0.05em"][..],
        ),
        (
            "slash_letter_spacing",
            &["-0.22em", "-0.1em", "0em", "0.025em"][..],
        ),
    ] {
        let Some(spacing) = value.get(field).and_then(Value::as_str) else {
            return Err("Letter spacing is invalid");
        };
        if !allowed.contains(&spacing) {
            return Err("Letter spacing is invalid");
        }
    }

    let mut normalized = defaults.clone();
    for (field, max_len) in [("title_markup", 2000usize), ("subtitle_markup", 1000usize)] {
        let markup = value.get(field).and_then(Value::as_str).unwrap_or("");
        if markup.chars().count() > max_len
            || markup
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
        {
            return Err("Branding markup is too long or contains invalid characters");
        }
    }

    for field in [
        "title",
        "subtitle",
        "title_markup",
        "subtitle_markup",
        "slash_color",
        "title_color",
        "title_font_size",
        "title_font_weight",
        "title_letter_spacing",
        "slash_font_size",
        "slash_letter_spacing",
        "subtitle_color",
        "subtitle_font_size",
        "subtitle_font_weight",
    ] {
        normalized[field] = value.get(field).unwrap_or(&defaults[field]).clone();
    }
    Ok(normalized)
}

pub fn handle_branding(server: &mut Server) {
    server.get("/api/branding", |_, res| {
        res.status = 200;
        res.body = serde_json::to_vec(&load_branding()).unwrap_or_else(|_| b"{}".to_vec());
        res.content_type = "application/json".to_string();
        res.headers
            .insert("Cache-Control".to_string(), "no-store".to_string());
    });

    server.get("/api/admin/branding", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }
        res.status = 200;
        res.body = serde_json::to_vec(&load_branding()).unwrap_or_else(|_| b"{}".to_vec());
        res.content_type = "application/json".to_string();
    });

    server.post("/api/admin/branding", |req, res| {
        if let Err((status, body)) = parse_admin_payload(req) {
            res.status = status;
            res.body = body;
            res.content_type = "application/json".to_string();
            return;
        }
        let payload: Value = match serde_json::from_slice(&req.body) {
            Ok(value) => value,
            Err(_) => {
                res.status = 400;
                res.body = b"{\"error\":\"Invalid customer branding JSON\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };
        let branding = match validate_branding(&payload) {
            Ok(value) => value,
            Err(error) => {
                res.status = 400;
                res.body = serde_json::to_vec(&json!({"error": error})).unwrap_or_default();
                res.content_type = "application/json".to_string();
                return;
            }
        };
        let encoded = match serde_json::to_string(&branding) {
            Ok(value) => value,
            Err(_) => {
                res.status = 500;
                res.body = b"{\"error\":\"Unable to encode customer branding\"}".to_vec();
                res.content_type = "application/json".to_string();
                return;
            }
        };
        let txn = match get_db().begin_write() {
            Ok(txn) => txn,
            Err(error) => {
                res.status = 500;
                res.body =
                    serde_json::to_vec(&json!({"error": error.to_string()})).unwrap_or_default();
                res.content_type = "application/json".to_string();
                return;
            }
        };
        {
            let mut table = match txn.open_table(CONFIG_TABLE) {
                Ok(table) => table,
                Err(error) => {
                    res.status = 500;
                    res.body = serde_json::to_vec(&json!({"error": error.to_string()}))
                        .unwrap_or_default();
                    res.content_type = "application/json".to_string();
                    return;
                }
            };
            if let Err(error) = table.insert("customer_branding", encoded.as_str()) {
                res.status = 500;
                res.body =
                    serde_json::to_vec(&json!({"error": error.to_string()})).unwrap_or_default();
                res.content_type = "application/json".to_string();
                return;
            }
        }
        if let Err(error) = txn.commit() {
            res.status = 500;
            res.body = serde_json::to_vec(&json!({"error": error.to_string()})).unwrap_or_default();
            res.content_type = "application/json".to_string();
            return;
        }
        res.status = 200;
        res.body = b"{\"ok\":true}".to_vec();
        res.content_type = "application/json".to_string();
    });
}
