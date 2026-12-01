pub mod auth;
pub mod dashboard;
pub mod qos;
pub mod rates;
pub mod sales_monitoring;
pub mod system_health;
pub mod users;
pub mod vouchers;
pub mod vendos;
pub mod wifi;
pub mod network;
pub mod access_points;

use crate::network::server::Server;
use dashboard::handle_dashboard;
use qos::handle_qos;
use rates::handle_rates;
use sales_monitoring::handle_sales_monitoring;
use system_health::handle_system_health;
use users::handle_users;
use vouchers::handle_vouchers;
use wifi::handle_wifi;
use vendos::handle_vendos;
use network::handle_network;
use access_points::handle_access_points;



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
    handle_vendos(server);
    handle_network(server);
    handle_access_points(server);
}
