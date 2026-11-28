pub mod auth;
pub mod dashboard;
pub mod qos;
pub mod rates;
pub mod users;
pub mod vouchers;
pub mod vendos;
pub mod wifi;

use crate::network::server::Server;
use dashboard::handle_dashboard;
use qos::handle_qos;
use rates::handle_rates;
use users::handle_users;
use vouchers::handle_vouchers;
use wifi::handle_wifi;
use vendos::handle_vendos;

pub const LAN_SUBNET: &str = "10.0.";

pub const LAN_SUBNET: &str = "10.0.";
pub fn admin(server: &mut Server) {
    handle_rates(server);
    handle_vouchers(server);
    handle_qos(server);
    handle_users(server);
    handle_wifi(server);
    handle_dashboard(server);
    handle_vendos(server);
}
