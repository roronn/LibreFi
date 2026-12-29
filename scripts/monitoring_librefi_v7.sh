#!/bin/sh
# monitoring_librefi_v7.sh
# LibreFi first-boot provisioning for OpenWrt 25.12.x on an x86-64 mini PC.
#
# Run as root after a clean OpenWrt install, with the mini-PC switch-trunk
# NIC connected and the managed switch already configured as follows:
# VLAN 1 untagged/PVID 1 for management; VLANs 10/20/30/40 tagged to this NIC.
#
# Defaults match the LibreFi mini-PC layout. Override UPLINK_DEV if needed:
#   UPLINK_DEV=eth0 sh monitoring_librefi_v7.sh
# Optional additional DHCP WANs (leave unset until matching switch VLANs exist):
#   WAN3_VLAN=50 WAN4_VLAN=60 WAN5_VLAN=70 sh monitoring_librefi_v7.sh
# WAN3_VLAN/WAN4_VLAN/WAN5_VLAN must be unique VLAN IDs not used by 1/10/20/30/40.
#
# This provisions OpenWrt only. It does not install the LibreFi executable,
# configure the managed switch, or configure mwan3. WAN2-5 may remain down
# until their corresponding ISP links and switch VLANs are connected.

set -eu

UPLINK_DEV="${UPLINK_DEV:-eth0}"
MGMT_IP="192.168.1.1"
CUSTOMER_IP="10.0.0.1"
VENDO_IP="10.40.0.1"
NETMASK="255.255.255.0"
LUCI_PORT="8081"
DNS_PORT="5353"
WAN3_VLAN="${WAN3_VLAN:-}"
WAN4_VLAN="${WAN4_VLAN:-}"
WAN5_VLAN="${WAN5_VLAN:-}"
OPTIONAL_WANS=""
OPTIONAL_WAN_VLANS=""

fail() {
    echo "ERROR: $*" >&2
    exit 1
}

[ "$(id -u)" = "0" ] || fail "Run this script as root."
command -v uci >/dev/null 2>&1 || fail "uci is missing; this is not an OpenWrt system."
command -v ip >/dev/null 2>&1 || fail "ip command is missing."
[ -f /etc/config/network ] || fail "Missing /etc/config/network."
[ -f /etc/config/dhcp ] || fail "Missing /etc/config/dhcp."
[ -f /etc/config/firewall ] || fail "Missing /etc/config/firewall."
[ -x /etc/init.d/network ] || fail "OpenWrt network service is missing."
[ -x /etc/init.d/dnsmasq ] || fail "dnsmasq service is missing."
[ -x /etc/init.d/firewall ] || fail "firewall service is missing."
ip link show dev "$UPLINK_DEV" >/dev/null 2>&1 || fail "Uplink device '$UPLINK_DEV' was not found."

# Additional WANs are opt-in. Do not invent VLAN IDs or alter the existing
# switch layout when only ISP1/ISP2 are physically connected.
validate_wan_vlan() {
    wan_name="$1"
    vlan_id="$2"
    [ -n "$vlan_id" ] || return 0
    case "$vlan_id" in
        *[!0-9]*) fail "$wan_name must be a numeric VLAN ID." ;;
    esac
    [ "$vlan_id" -ge 2 ] 2>/dev/null && [ "$vlan_id" -le 4094 ] 2>/dev/null ||
        fail "$wan_name VLAN ID must be between 2 and 4094."
    case "$vlan_id" in
        1|10|20|30|40) fail "$wan_name VLAN $vlan_id is reserved by the existing LibreFi layout." ;;
    esac
    case " $OPTIONAL_WAN_VLANS " in
        *" $vlan_id "*) fail "Duplicate optional WAN VLAN ID: $vlan_id." ;;
    esac
    OPTIONAL_WAN_VLANS="$OPTIONAL_WAN_VLANS $vlan_id"
    OPTIONAL_WANS="$OPTIONAL_WANS $wan_name:$vlan_id"
}
validate_wan_vlan wan3 "$WAN3_VLAN"
validate_wan_vlan wan4 "$WAN4_VLAN"
validate_wan_vlan wan5 "$WAN5_VLAN"

STAMP="$(date +%Y%m%d-%H%M%S)"
BACKUP="/root/monitoring_librefi_v7-backup-$STAMP"
mkdir -p "$BACKUP"
for cfg in network dhcp firewall uhttpd; do
    if [ -f "/etc/config/$cfg" ]; then
        cp -p "/etc/config/$cfg" "$BACKUP/$cfg"
    fi
done

echo "Backup created: $BACKUP"
echo "Configuring bridge VLANs and interfaces on $UPLINK_DEV..."

# Single-NIC trunk bridge. VLAN 1 is untagged management; 10/20/30/40
# are tagged on the mini-PC uplink.
uci -q delete network.br_lan || true
uci set network.br_lan='device'
uci set network.br_lan.name='br-lan'
uci set network.br_lan.type='bridge'
uci set network.br_lan.vlan_filtering='1'
uci add_list network.br_lan.ports="$UPLINK_DEV"

for section in vlan1 vlan10 vlan20 vlan30 vlan40; do
    uci -q delete "network.$section" || true
done
for entry in $OPTIONAL_WANS; do
    vid="${entry#*:}"
    uci -q delete "network.vlan$vid" || true
done

uci set network.vlan1='bridge-vlan'
uci set network.vlan1.device='br-lan'
uci set network.vlan1.vlan='1'
uci add_list network.vlan1.ports="$UPLINK_DEV:u*"

for vid in 10 20 30 40; do
    uci set "network.vlan$vid=bridge-vlan"
    uci set "network.vlan$vid.device=br-lan"
    uci set "network.vlan$vid.vlan=$vid"
    uci add_list "network.vlan$vid.ports=$UPLINK_DEV:t"
done
for entry in $OPTIONAL_WANS; do
    vid="${entry#*:}"
    uci set "network.vlan$vid=bridge-vlan"
    uci set "network.vlan$vid.device=br-lan"
    uci set "network.vlan$vid.vlan=$vid"
    uci add_list "network.vlan$vid.ports=$UPLINK_DEV:t"
done

# Management LAN: VLAN 1, 192.168.1.1/24.
uci set network.lan='interface'
uci set network.lan.device='br-lan.1'
uci set network.lan.proto='static'
uci set network.lan.ipaddr="$MGMT_IP"
uci set network.lan.netmask="$NETMASK"

# ISP VLANs: VLAN 10 and VLAN 20. wan2 is intentionally allowed to be down.
uci set network.wan='interface'
uci set network.wan.device='br-lan.10'
uci set network.wan.proto='dhcp'
uci set network.wan2='interface'
uci set network.wan2.device='br-lan.20'
uci set network.wan2.proto='dhcp'

# Clear stale optional WAN interfaces, then create only those explicitly mapped
# to VLANs supplied by the installer/operator.
for idx in 3 4 5; do
    old_device="$(uci -q get "network.wan$idx.device" 2>/dev/null || true)"
    case "$old_device" in
        br-lan.*)
            old_vid="${old_device#br-lan.}"
            case "$old_vid" in
                ''|*[!0-9]*|1|10|20|30|40) ;;
                *) uci -q delete "network.vlan$old_vid" || true ;;
            esac
            ;;
    esac
    uci -q delete "network.wan$idx" || true
done
for entry in $OPTIONAL_WANS; do
    wan_name="${entry%%:*}"
    vid="${entry#*:}"
    uci set "network.$wan_name=interface"
    uci set "network.$wan_name.device=br-lan.$vid"
    uci set "network.$wan_name.proto=dhcp"
done

# Customer VLAN 30 and Vendo VLAN 40.
uci set network.lan30='interface'
uci set network.lan30.device='br-lan.30'
uci set network.lan30.proto='static'
uci set network.lan30.ipaddr="$CUSTOMER_IP"
uci set network.lan30.netmask="$NETMASK"

uci set network.vendo='interface'
uci set network.vendo.device='br-lan.40'
uci set network.vendo.proto='static'
uci set network.vendo.ipaddr="$VENDO_IP"
uci set network.vendo.netmask="$NETMASK"

# Bring up the VLAN interfaces before installing LuCI so package downloads
# use WAN1 on VLAN 10. The switch trunk and ISP VLAN must already work.
uci commit network
echo "Applying network interfaces so WAN1 can reach package repositories..."
/etc/init.d/network restart

# Wait for WAN1 to obtain an IPv4 lease and install a default route before
# attempting package downloads. Do not mistake a slow DHCP response for success.
WAN_READY=0
for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30; do
    if ip -4 addr show dev br-lan.10 2>/dev/null | grep -q 'inet ' &&
       ip -4 route show default 2>/dev/null | grep -q 'dev br-lan.10'; then
        WAN_READY=1
        break
    fi
    sleep 1
done
[ "$WAN_READY" = "1" ] || fail "WAN1 did not obtain an IPv4 address/default route on VLAN 10. Check ISP service and the switch's VLAN 10 tagging; backup: $BACKUP."

if [ ! -e /www/cgi-bin/luci ]; then
    echo "LuCI is missing; installing it now..."
    if command -v apk >/dev/null 2>&1; then
        apk update
        apk add luci
    elif command -v opkg >/dev/null 2>&1; then
        opkg update
        opkg install luci
    else
        fail "Neither apk nor opkg is available; cannot install LuCI."
    fi
fi

[ -f /etc/config/uhttpd ] || fail "LuCI installation did not create /etc/config/uhttpd."
[ -x /etc/init.d/uhttpd ] || fail "LuCI installation did not provide the uHTTPd service."
[ -e /www/cgi-bin/luci ] || fail "LuCI installation completed but /www/cgi-bin/luci is missing."
if [ ! -f "$BACKUP/uhttpd" ]; then
    cp -p /etc/config/uhttpd "$BACKUP/uhttpd"
fi

echo "Configuring DHCP and DNS on port $DNS_PORT..."

# Use the default dnsmasq section, but bind it to the three local networks.
uci set dhcp.@dnsmasq[0].port="$DNS_PORT"
uci set dhcp.@dnsmasq[0].noresolv='1'
uci set dhcp.@dnsmasq[0].localservice='1'
uci -q delete dhcp.@dnsmasq[0].interface || true
uci add_list dhcp.@dnsmasq[0].interface='lan'
uci add_list dhcp.@dnsmasq[0].interface='lan30'
uci add_list dhcp.@dnsmasq[0].interface='vendo'
uci -q delete dhcp.@dnsmasq[0].server || true
uci add_list dhcp.@dnsmasq[0].server='1.1.1.1'
uci add_list dhcp.@dnsmasq[0].server='8.8.8.8'
uci -q delete dhcp.@dnsmasq[0].address || true

# Do not override OS connectivity-check hostnames in DNS.
# Keep their public DNS answers; unauthenticated HTTP probes are intercepted
# by the captive-portal firewall rules instead.

# Management DHCP.
uci set dhcp.lan='dhcp'
uci set dhcp.lan.interface='lan'
uci set dhcp.lan.start='100'
uci set dhcp.lan.limit='150'
uci set dhcp.lan.leasetime='12h'
uci -q delete dhcp.lan.dhcp_option || true
uci add_list dhcp.lan.dhcp_option="6,$MGMT_IP"

# Customer DHCP.
uci set dhcp.lan30='dhcp'
uci set dhcp.lan30.interface='lan30'
uci set dhcp.lan30.start='100'
uci set dhcp.lan30.limit='150'
uci set dhcp.lan30.leasetime='12h'
uci -q delete dhcp.lan30.dhcp_option || true
uci add_list dhcp.lan30.dhcp_option="6,$CUSTOMER_IP"
uci set dhcp.lan30.ra='disabled'
uci set dhcp.lan30.dhcpv6='disabled'
uci set dhcp.lan30.ndp='disabled'

# Vendo DHCP.
uci set dhcp.vendo='dhcp'
uci set dhcp.vendo.interface='vendo'
uci set dhcp.vendo.start='100'
uci set dhcp.vendo.limit='150'
uci set dhcp.vendo.leasetime='12h'
uci -q delete dhcp.vendo.dhcp_option || true
uci add_list dhcp.vendo.dhcp_option="6,$VENDO_IP"
uci set dhcp.vendo.ra='disabled'
uci set dhcp.vendo.dhcpv6='disabled'
uci set dhcp.vendo.ndp='disabled'

echo "Configuring firewall zones, forwarding, and local service access..."

# Locate the standard firewall zones created by a clean OpenWrt install.
LAN_ZONE="$(uci -q show firewall | sed -n "/\.name='lan'$/s/\.name=.*//p" | head -n 1 || true)"
WAN_ZONE="$(uci -q show firewall | sed -n "/\.name='wan'$/s/\.name=.*//p" | head -n 1 || true)"
[ -n "$LAN_ZONE" ] || fail "Could not locate the standard LAN firewall zone. Backup is at $BACKUP."
[ -n "$WAN_ZONE" ] || fail "Could not locate the standard WAN firewall zone. Backup is at $BACKUP."

uci set "$LAN_ZONE.input=ACCEPT"
uci set "$LAN_ZONE.output=ACCEPT"
uci set "$LAN_ZONE.forward=ACCEPT"
uci -q delete "$LAN_ZONE.network" || true
uci add_list "$LAN_ZONE.network=lan"

uci set "$WAN_ZONE.input=REJECT"
uci set "$WAN_ZONE.output=ACCEPT"
uci set "$WAN_ZONE.forward=REJECT"
uci set "$WAN_ZONE.masq=1"
uci set "$WAN_ZONE.mtu_fix=1"
uci -q delete "$WAN_ZONE.network" || true
uci add_list "$WAN_ZONE.network=wan"
uci add_list "$WAN_ZONE.network=wan2"
for entry in $OPTIONAL_WANS; do
    wan_name="${entry%%:*}"
    uci add_list "$WAN_ZONE.network=$wan_name"
done

# Separate customer and Vendo zones; neither can initiate traffic to the other.
uci -q delete firewall.customer || true
uci set firewall.customer='zone'
uci set firewall.customer.name='customer'
uci add_list firewall.customer.network='lan30'
uci set firewall.customer.input='REJECT'
uci set firewall.customer.output='ACCEPT'
uci set firewall.customer.forward='REJECT'

uci -q delete firewall.vendo || true
uci set firewall.vendo='zone'
uci set firewall.vendo.name='vendo'
uci add_list firewall.vendo.network='vendo'
uci set firewall.vendo.input='REJECT'
uci set firewall.vendo.output='ACCEPT'
uci set firewall.vendo.forward='REJECT'

# Ensure the three intended outbound paths exist.
uci -q delete firewall.librefi_lan_wan || true
uci set firewall.librefi_lan_wan='forwarding'
uci set firewall.librefi_lan_wan.src='lan'
uci set firewall.librefi_lan_wan.dest='wan'

uci -q delete firewall.librefi_customer_wan || true
uci set firewall.librefi_customer_wan='forwarding'
uci set firewall.librefi_customer_wan.src='customer'
uci set firewall.librefi_customer_wan.dest='wan'

uci -q delete firewall.librefi_vendo_wan || true
uci set firewall.librefi_vendo_wan='forwarding'
uci set firewall.librefi_vendo_wan.src='vendo'
uci set firewall.librefi_vendo_wan.dest='wan'

# DHCP, DNS and HTTP to the router from customer/Vendo networks.
for rule in dhcp_customer dhcp_vendo dns_customer dns_vendo http_customer http_vendo; do
    uci -q delete "firewall.librefi_$rule" || true
done

uci set firewall.librefi_dhcp_customer='rule'
uci set firewall.librefi_dhcp_customer.name='Allow-DHCP-Customer'
uci set firewall.librefi_dhcp_customer.src='customer'
uci set firewall.librefi_dhcp_customer.proto='udp'
uci set firewall.librefi_dhcp_customer.dest_port='67'
uci set firewall.librefi_dhcp_customer.target='ACCEPT'

uci set firewall.librefi_dhcp_vendo='rule'
uci set firewall.librefi_dhcp_vendo.name='Allow-DHCP-Vendo'
uci set firewall.librefi_dhcp_vendo.src='vendo'
uci set firewall.librefi_dhcp_vendo.proto='udp'
uci set firewall.librefi_dhcp_vendo.dest_port='67'
uci set firewall.librefi_dhcp_vendo.target='ACCEPT'

for zone in customer vendo; do
    uci set "firewall.librefi_dns_$zone=rule"
    uci set "firewall.librefi_dns_$zone.name=Allow-DNS-$zone"
    uci set "firewall.librefi_dns_$zone.src=$zone"
    uci set "firewall.librefi_dns_$zone.proto=tcp udp"
    uci set "firewall.librefi_dns_$zone.dest_port=$DNS_PORT"
    uci set "firewall.librefi_dns_$zone.target=ACCEPT"

    uci set "firewall.librefi_http_$zone=rule"
    uci set "firewall.librefi_http_$zone.name=Allow-HTTP-$zone"
    uci set "firewall.librefi_http_$zone.src=$zone"
    uci set "firewall.librefi_http_$zone.proto=tcp"
    uci set "firewall.librefi_http_$zone.dest_port=80"
    uci set "firewall.librefi_http_$zone.target=ACCEPT"
done

# Management DHCP advertises the router on standard DNS port 53. dnsmasq
# listens on the shared non-conflicting port 5353, so redirect management
# clients' standard DNS requests to the management address and listener.
uci -q delete firewall.librefi_dns_management || true
uci set firewall.librefi_dns_management='redirect'
uci set firewall.librefi_dns_management.name='Redirect-DNS-Management'
uci set firewall.librefi_dns_management.src='lan'
uci set firewall.librefi_dns_management.src_dport='53'
uci set firewall.librefi_dns_management.dest_ip="$MGMT_IP"
uci set firewall.librefi_dns_management.dest_port="$DNS_PORT"
uci set firewall.librefi_dns_management.proto='tcp udp'
uci set firewall.librefi_dns_management.target='DNAT'

echo "Moving LuCI to management-only HTTP port $LUCI_PORT..."
uci -q delete uhttpd.main.listen_http || true
uci add_list uhttpd.main.listen_http="$MGMT_IP:$LUCI_PORT"
uci -q delete uhttpd.main.listen_https || true
uci set uhttpd.main.redirect_https='0'

# Save all configuration before applying services.
uci commit dhcp
uci commit firewall
uci commit uhttpd

if command -v fw4 >/dev/null 2>&1; then
    fw4 check || fail "Firewall validation failed. Original configs are backed up at $BACKUP."
fi

echo "Applying DHCP, firewall, and LuCI settings..."
/etc/init.d/dnsmasq restart
/etc/init.d/firewall restart
/etc/init.d/uhttpd restart

echo
echo "MONITORING_LIBREFI_V7 CONFIGURATION COMPLETE"
echo "Backup directory: $BACKUP"
echo "Management/LuCI: http://$MGMT_IP:$LUCI_PORT/cgi-bin/luci"
echo "Customer gateway/portal: http://$CUSTOMER_IP"
echo "Vendo gateway: $VENDO_IP"
echo "WAN 1: VLAN 10 (DHCP); WAN 2: VLAN 20 (DHCP, optional)"
for entry in $OPTIONAL_WANS; do
    wan_name="${entry%%:*}"
    vid="${entry#*:}"
    echo "$wan_name: VLAN $vid (DHCP, optional)"
done
echo "Customer: VLAN 30; Vendo: VLAN 40"
echo "DNS listener: port $DNS_PORT; upstream: 1.1.1.1 and 8.8.8.8"
echo
echo "The managed switch must already carry VLAN 1 untagged and VLANs 10/20/30/40 tagged to $UPLINK_DEV."
if [ -n "$OPTIONAL_WANS" ]; then
    echo "Additional WAN VLANs must also be tagged to $UPLINK_DEV and mapped to ISP ports on the switch."
fi
echo "Keep laptop management on a switch port assigned untagged VLAN 1 / PVID 1."
echo "LuCI was installed if missing and is bound to management HTTP port $LUCI_PORT."
echo "This script does not install LibreFi, create Vendo reservations, configure the switch, or configure mwan3."
