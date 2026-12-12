pub mod access_points;
pub mod auth;
pub mod dashboard;
pub mod network;
pub mod multi_wan;
pub mod qos;
pub mod rates;
pub mod sales_monitoring;
pub mod system_health;
pub mod system_logs;
pub mod users;
pub mod vendos;
pub mod vouchers;
pub mod wifi;
pub mod usb_backup;

use crate::network::server::Server;
use access_points::handle_access_points;
use dashboard::handle_dashboard;
use network::handle_network;
use multi_wan::handle_multi_wan;
use qos::handle_qos;
use rates::handle_rates;
use sales_monitoring::handle_sales_monitoring;
use system_health::handle_system_health;
use system_logs::handle_system_logs;
use users::handle_users;
use vendos::handle_vendos;
use vouchers::handle_vouchers;
use wifi::handle_wifi;
use usb_backup::handle_usb_backup;

pub fn admin(server: &mut Server) {
    auth::handle_auth(server);
    handle_rates(server);
    handle_vouchers(server);
    handle_qos(server);
    handle_users(server);
    handle_wifi(server);
    handle_dashboard(server);
    handle_sales_monitoring(server);
    handle_system_health(server);
    handle_system_logs(server);
    handle_vendos(server);
    handle_network(server);
    handle_multi_wan(server);
    handle_access_points(server);
    handle_usb_backup(server);
}
