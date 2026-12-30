use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use serde_json::{Value, json};
use std::net::Ipv4Addr;
use std::sync::{Mutex, MutexGuard, OnceLock};

const BASE_URL: &str = "http://127.0.0.1:8080";

// These tests share one running server and database. Serialize them so tests
// that change persistent network settings cannot interfere with other requests.
static API_TEST_LOCK: Mutex<()> = Mutex::new(());

fn api_test_guard() -> MutexGuard<'static, ()> {
    API_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn admin_cookie() -> &'static str {
    static COOKIE: OnceLock<String> = OnceLock::new();
    COOKIE.get_or_init(|| {
        let password = std::env::var("LIBREFI_ADMIN_TEST_PASSWORD")
            .expect("Set LIBREFI_ADMIN_TEST_PASSWORD when running API integration tests");
        let status: Value = ureq::get(&format!("{BASE_URL}/api/admin/auth/status"))
            .call()
            .expect("Admin auth status endpoint unavailable")
            .into_json()
            .expect("Invalid admin auth status");
        let action = if status["setup_required"] == true {
            "setup"
        } else {
            "login"
        };
        let response = ureq::post(&format!("{BASE_URL}/api/admin/auth/{action}"))
            .set("Origin", BASE_URL)
            .send_json(json!({"password": password}))
            .expect("Admin setup/login failed; check LIBREFI_ADMIN_TEST_PASSWORD");
        response
            .header("Set-Cookie")
            .expect("Admin auth response did not set a session cookie")
            .split(';')
            .next()
            .expect("Invalid session cookie")
            .to_string()
    })
}

fn admin_get(url: &str) -> std::result::Result<ureq::Response, ureq::Error> {
    ureq::get(url).set("Cookie", admin_cookie()).call()
}

fn admin_post(url: &str, payload: Value) -> std::result::Result<ureq::Response, ureq::Error> {
    ureq::post(url)
        .set("Cookie", admin_cookie())
        .set("Origin", BASE_URL)
        .send_json(payload)
}

fn admin_put(url: &str, payload: Value) -> std::result::Result<ureq::Response, ureq::Error> {
    ureq::put(url)
        .set("Cookie", admin_cookie())
        .set("Origin", BASE_URL)
        .send_json(payload)
}

fn admin_delete(url: &str, payload: Value) -> std::result::Result<ureq::Response, ureq::Error> {
    ureq::delete(url)
        .set("Cookie", admin_cookie())
        .set("Origin", BASE_URL)
        .send_json(payload)
}

fn query_payload(payload: Value) -> String {
    BASE64.encode(payload.to_string())
}

fn query_string(payload: &str) -> String {
    payload.replace("+", "%2B").replace("/", "%2F")
}

#[test]
fn test_get_dashboard() {
    let _guard = api_test_guard();
    let payload = query_payload(json!({"id": 1}));
    let url = format!(
        "{BASE_URL}/api/admin/dashboard?payload={}",
        query_string(&payload)
    );
    let response = admin_get(&url).expect("Failed to reach dashboard endpoint");
    assert_eq!(response.status(), 200);
}

#[test]
fn test_rates_crud() {
    let _guard = api_test_guard();
    let url = format!("{BASE_URL}/api/admin/rates");
    let post_res =
        admin_post(&url, json!({"price": 10.0, "time": 3600})).expect("Failed to POST rate");
    assert_eq!(post_res.status(), 200);

    let get_payload = query_payload(json!({"id": 1}));
    let get_url = format!("{url}?payload={}", query_string(&get_payload));
    assert_eq!(
        admin_get(&get_url).expect("Failed to GET rates").status(),
        200
    );

    let _ = admin_put(&url, json!({"id": 999999, "price": 20.0, "time": 7200}));
    let _ = admin_delete(&url, json!({"id": 999999}));
}

#[test]
fn test_get_users() {
    let _guard = api_test_guard();
    let payload = query_payload(json!({"id": 1}));
    let url = format!(
        "{BASE_URL}/api/admin/users?payload={}",
        query_string(&payload)
    );
    let response = admin_get(&url).expect("Failed to GET users");
    assert_eq!(response.status(), 200);
}

#[test]
fn test_post_qos() {
    let _guard = api_test_guard();
    let url = format!("{BASE_URL}/api/admin/qos");
    let _ = admin_post(
        &url,
        json!({
            "download": 10.0, "upload": 5.0,
            "global_download": 100.0, "global_upload": 50.0
        }),
    );
}

#[test]
fn test_post_wifi() {
    let _guard = api_test_guard();
    let url = format!("{BASE_URL}/api/admin/wifi");
    let _ = admin_post(
        &url,
        json!({
            "ssid_2g": "TestWiFi_2G", "key_2g": "testpassword",
            "disabled_2g": false, "ssid_5g": "TestWiFi_5G",
            "key_5g": "testpassword", "disabled_5g": false
        }),
    );
}

#[test]
fn test_vouchers() {
    let _guard = api_test_guard();
    let payload = query_payload(json!({"id": 1}));
    let url = format!(
        "{BASE_URL}/api/admin/vouchers?payload={}",
        query_string(&payload)
    );
    let _ = admin_get(&url);

    let post_url = format!("{BASE_URL}/api/admin/vouchers");
    let created = admin_post(
        &post_url,
        json!({
            "price": 10.0,
            "time": 3600,
            "quantity": 1,
            "max_devices": 2
        }),
    )
    .expect("Failed to create voucher for deletion test");
    assert_eq!(created.status(), 200);
    let created_json: Value = created
        .into_json()
        .expect("Invalid voucher creation response");
    let code = created_json["vouchers"][0]["code"]
        .as_str()
        .expect("Created voucher has no code")
        .to_string();
    assert_eq!(
        created_json["vouchers"][0]["max_devices"],
        2,
        "The API must persist the per-batch device limit"
    );

    let deleted =
        admin_delete(&post_url, json!({"code": code})).expect("Failed to delete unused voucher");
    assert_eq!(deleted.status(), 200);
    let deleted_json: Value = deleted
        .into_json()
        .expect("Invalid voucher deletion response");
    assert_eq!(deleted_json["ok"], true);
    assert_eq!(deleted_json["deleted"], true);
}

#[test]
fn test_admin_api_requires_login() {
    let _guard = api_test_guard();
    let url = format!("{BASE_URL}/api/admin/dashboard");
    let result = ureq::get(&url).call();
    match result {
        Err(ureq::Error::Status(401, _)) => {}
        other => panic!("Expected 401 without admin session, got {other:?}"),
    }
}

#[test]
fn test_admin_vendo_management_lifecycle() {
    let _guard = api_test_guard();
    let base_url = format!("{BASE_URL}/api/admin/vendos");
    let create_response = admin_post(
        &base_url,
        json!({"name": format!("API Test Vendo {}", rand::random::<u32>())}),
    )
    .expect("Failed to register vendo");
    assert_eq!(create_response.status(), 201);

    let created: Value = create_response
        .into_json()
        .expect("Invalid registration response");
    assert_eq!(created["ok"], true);
    let vendo_id = created["vendo"]["vendo_id"]
        .as_str()
        .expect("Missing vendo_id")
        .to_string();
    let original_credential = created["credential"]
        .as_str()
        .expect("Missing one-time credential")
        .to_string();
    assert!(!original_credential.is_empty());

    let list_payload = query_payload(json!({"action": "get"}));
    let list_url = format!("{base_url}?payload={}", query_string(&list_payload));
    let listed: Value = admin_get(&list_url)
        .expect("Failed to list vendos")
        .into_json()
        .expect("Invalid vendo list");
    let entry = listed["vendos"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["vendo_id"] == vendo_id))
        .expect("New vendo was not returned");
    assert_eq!(entry["credential_active"], true);
    assert!(entry.get("credential").is_none());

    for enabled in [false, true] {
        let response = admin_put(&base_url, json!({"vendo_id": vendo_id, "enabled": enabled}))
            .expect("Failed to update vendo enabled state");
        assert_eq!(response.status(), 200);
    }

    let rotated: Value = admin_post(&format!("{base_url}/rotate"), json!({"vendo_id": vendo_id}))
        .expect("Failed to rotate vendo credential")
        .into_json()
        .expect("Invalid rotation response");
    let rotated_credential = rotated["credential"]
        .as_str()
        .expect("Missing rotated credential");
    assert_ne!(rotated_credential, original_credential);

    let revoke = admin_post(&format!("{base_url}/revoke"), json!({"vendo_id": vendo_id}))
        .expect("Failed to revoke vendo credential");
    assert_eq!(revoke.status(), 200);

    let final_payload = query_payload(json!({"action": "get"}));
    let final_url = format!("{base_url}?payload={}", query_string(&final_payload));
    let final_list: Value = admin_get(&final_url)
        .expect("Failed to list vendos after revocation")
        .into_json()
        .expect("Invalid final vendo list");
    let final_entry = final_list["vendos"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["vendo_id"] == vendo_id))
        .expect("Vendo disappeared after revocation");
    assert_eq!(final_entry["credential_active"], false);

    let deleted: Value = admin_delete(&base_url, json!({"vendo_id": vendo_id}))
        .expect("Failed to delete vendo")
        .into_json()
        .expect("Invalid deletion response");
    assert_eq!(deleted["ok"], true);

    let verify_payload = query_payload(json!({"action": "get"}));
    let verify_url = format!("{base_url}?payload={}", query_string(&verify_payload));
    let verify_list: Value = admin_get(&verify_url)
        .expect("Failed to list vendos after deletion")
        .into_json()
        .expect("Invalid final vendo list");
    assert!(
        !verify_list["vendos"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["vendo_id"] == vendo_id)
    );
}

#[test]
fn test_sales_monitoring_monthly_report() {
    let _guard = api_test_guard();
    let payload = query_payload(json!({"id": 1}));
    let url = format!(
        "{BASE_URL}/api/admin/sales-monitoring?payload={}",
        query_string(&payload)
    );
    let response = admin_get(&url).expect("Failed to load monthly sales monitoring report");
    assert_eq!(response.status(), 200);
    let report: Value = response
        .into_json()
        .expect("Invalid sales monitoring response");
    assert_eq!(report["ok"], true);
    assert_eq!(report["period"], "month");
    assert!(report["daily_sales"].is_array());
    assert!(report["per_vendo"].is_array());
    assert!(report["transactions"].is_array());
}

#[test]
fn test_external_access_point_registry_lifecycle() {
    let _guard = api_test_guard();
    let base_url = format!("{BASE_URL}/api/admin/access-points");

    let network_payload = query_payload(json!({"action": "get"}));
    let network_url = format!(
        "{BASE_URL}/api/admin/network?payload={}",
        query_string(&network_payload)
    );
    let network: Value = admin_get(&network_url)
        .expect("Failed to load LAN settings for access point test")
        .into_json()
        .expect("Invalid LAN settings response");
    let gateway: Ipv4Addr = network["gateway"]
        .as_str()
        .unwrap_or("10.0.0.1")
        .parse()
        .expect("Invalid detected customer gateway");
    let netmask: Ipv4Addr = network["netmask"]
        .as_str()
        .unwrap_or("255.255.255.0")
        .parse()
        .expect("Invalid detected customer netmask");
    let mask_bits = u32::from(netmask);
    let network_bits = u32::from(gateway) & mask_bits;
    let broadcast_bits = network_bits | !mask_bits;

    let list_payload = query_payload(json!({"action": "get"}));
    let list_url = format!("{base_url}?payload={}", query_string(&list_payload));
    let initial_list: Value = admin_get(&list_url)
        .expect("Failed to list existing access points")
        .into_json()
        .expect("Invalid access point list");
    let mut used_ips: Vec<String> = initial_list["access_points"]
        .as_array()
        .expect("Access point list is not an array")
        .iter()
        .filter_map(|item| item["ip"].as_str().map(str::to_string))
        .collect();

    let find_unused_ip = |used: &[String]| {
        (network_bits.saturating_add(1)..broadcast_bits).find_map(|bits| {
            let candidate = Ipv4Addr::from(bits).to_string();
            if candidate != gateway.to_string() && !used.iter().any(|ip| ip == &candidate) {
                Some(candidate)
            } else {
                None
            }
        })
    };

    let (create_ip, created) = (0..64)
        .find_map(|_| {
            let candidate = find_unused_ip(&used_ips)?;
            match admin_post(
                &base_url,
                json!({
                    "name": format!("AP Test {}", rand::random::<u32>()),
                    "ip": candidate,
                    "location": "Test room",
                    "enabled": true
                }),
            ) {
                Ok(response) => Some((candidate, response)),
                Err(ureq::Error::Status(409, _)) => {
                    // The database may contain an IP not reflected in the initial
                    // listing; mark it used and try the next address.
                    used_ips.push(candidate);
                    None
                }
                Err(error) => panic!("Failed to register external access point: {error}"),
            }
        })
        .expect("Could not find an unregistered LAN IP after 64 attempts");
    assert_eq!(created.status(), 201);
    let created_json: Value = created
        .into_json()
        .expect("Invalid access point registration response");
    let ap_id = created_json["access_point"]["ap_id"]
        .as_str()
        .expect("Missing access point ID")
        .to_string();

    let listed: Value = admin_get(&list_url)
        .expect("Failed to list access points")
        .into_json()
        .expect("Invalid access point list");
    assert!(
        listed["access_points"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["ap_id"] == ap_id && item["ip"] == create_ip)
    );

    let duplicate = admin_post(
        &base_url,
        json!({
            "name": "Duplicate AP",
            "ip": create_ip,
            "location": "",
            "enabled": true
        }),
    );
    assert!(matches!(duplicate, Err(ureq::Error::Status(409, _))));

    used_ips.push(create_ip);
    let update_ip = find_unused_ip(&used_ips)
        .expect("No second unused host IP available for access point update test");
    let updated = admin_put(
        &base_url,
        json!({
            "ap_id": ap_id,
            "name": "Updated AP",
            "ip": update_ip,
            "location": "Second floor",
            "enabled": false
        }),
    )
    .expect("Failed to update access point");
    assert_eq!(updated.status(), 200);

    let deleted =
        admin_delete(&base_url, json!({"ap_id": ap_id})).expect("Failed to remove access point");
    assert_eq!(deleted.status(), 200);
    let deleted_json: Value = deleted
        .into_json()
        .expect("Invalid access point deletion response");
    assert_eq!(deleted_json["deleted"], true);
}

#[test]
fn test_installation_network_status_is_read_only() {
    let _guard = api_test_guard();
    let base_url = format!("{BASE_URL}/api/admin/network");
    let get_payload = query_payload(json!({"action": "get"}));
    let get_url = format!("{base_url}?payload={}", query_string(&get_payload));
    let status: Value = admin_get(&get_url)
        .expect("Failed to load live OpenWrt network status")
        .into_json()
        .expect("Invalid live network status response");

    assert_eq!(status["customer_interface"], "lan30");
    assert!(status.get("available").is_some());
    assert!(status.get("apply_status").is_some());
    assert!(status.get("gateway").is_some());
    assert!(status.get("netmask").is_some());
    assert!(status.get("portal_ip").is_none());
    assert!(status.get("lan_iface").is_none());

    let old_write_endpoint = admin_post(
        &base_url,
        json!({
            "lan_iface": "br-lan",
            "portal_ip": "10.20.30.1",
            "lan_netmask": "255.255.0.0",
            "portal_dns_port": 5353,
            "upstream_dns": ["1.1.1.1"]
        }),
    );
    assert!(matches!(
        old_write_endpoint,
        Err(ureq::Error::Status(404, _))
    ));

    let refresh_url = format!("{BASE_URL}/api/admin/network/refresh");
    let refresh = admin_post(&refresh_url, json!({}));
    assert!(matches!(refresh, Err(ureq::Error::Status(400, _))));
}

#[test]
fn test_system_health_report_requires_admin_and_returns_metrics() {
    let _guard = api_test_guard();
    let unauthenticated = ureq::get(&format!("{BASE_URL}/api/admin/system-health")).call();
    assert!(matches!(unauthenticated, Err(ureq::Error::Status(401, _))));

    let payload = query_payload(json!({"id": 1}));
    let url = format!(
        "{BASE_URL}/api/admin/system-health?payload={}",
        query_string(&payload)
    );
    let response = admin_get(&url).expect("Failed to load system health report");
    assert_eq!(response.status(), 200);
    let report: Value = response
        .into_json()
        .expect("Invalid system health response");
    assert_eq!(report["ok"], true);
    assert_eq!(report["server_status"], "online");
    assert!(report["app_uptime_seconds"].is_number());
    assert!(report["database_status"].is_string());
    assert!(report["network"]["internet_reachable"].is_boolean());
}
