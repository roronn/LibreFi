# LibreFi — OpenWrt x86-64 Mini PC Installation

This guide applies to both `multivendo_monitoring` and `multivendo_monitoring_v7`, targeting OpenWrt 25.12.x on an x86-64 EFI mini PC.

The supported binary target is **`x86_64-unknown-linux-musl`**. Do not install a Windows binary or a normal Ubuntu `x86_64-unknown-linux-gnu` binary on OpenWrt.

## 1. Download the tested LibreFi binary

1. Open the repository's **Actions** tab.
2. Open the latest successful **Rust build and tests** run for branch `multivendo_monitoring`.
3. Download the artifact named `librefi-openwrt-x86_64`.
4. Extract it. The executable is named `librefi`.

You can also build it from Linux or WSL with nightly Rust:

```sh
rustup toolchain install nightly --profile minimal
rustup target add x86_64-unknown-linux-musl --toolchain nightly
cargo build --release --locked --target x86_64-unknown-linux-musl
```

The frontend is already embedded in the binary through the committed `dist/` assets. Node.js is not required to install the CI artifact.

## 2. Configure the managed switch

Configure the managed switch manually. LibreFi does not create or manage switch VLANs.

### Confirmed hardware and port layout

The tested switch is a **TP-Link Easy Smart TL-SG108E, hardware V6.0**, running firmware **1.0.0 Build 20250710 Rel.71093**.

The following is the port map used for the documented installation. Change the port numbers only when your physical cabling differs.

| Switch port | Connected device | VLAN membership | Port mode / PVID |
|---|---|---|---|
| 1 | OpenWrt mini-PC (single-NIC trunk) | VLAN 1 untagged; VLANs 10, 20, 30, 40 tagged | Trunk; PVID 1 |
| 2 | ISP 1 modem/router | VLAN 10 untagged | Access; PVID 10 |
| 3 | ISP 2 modem/router | VLAN 20 untagged | Access; PVID 20 |
| 4 | Vendo 1 | VLAN 40 untagged | Access; PVID 40 |
| 5 | AP 1 | VLAN 30 untagged | Access; PVID 30 |
| 6 | AP 2 | VLAN 30 untagged | Access; PVID 30 |
| 7 | AP 3 | VLAN 30 untagged | Access; PVID 30 |
| 8 | Admin / management laptop | VLAN 1 untagged | Access; PVID 1 |

### VLAN membership

Configure the 802.1Q VLAN membership as follows:

| VLAN ID | Purpose | Untagged ports | Tagged ports |
|---:|---|---|---|
| 1 | Management | 1, 8 | None |
| 10 | ISP 1 WAN | 2 | 1 |
| 20 | ISP 2 WAN | 3 | 1 |
| 30 | Customer Wi-Fi / AP network | 5, 6, 7 | 1 |
| 40 | Vendo network | 4 | 1 |

Set the port PVIDs to:

| Port | PVID |
|---:|---:|
| 1 | 1 |
| 2 | 10 |
| 3 | 20 |
| 4 | 40 |
| 5, 6, 7 | 30 |
| 8 | 1 |

**Important:** Port 1 is the mini-PC trunk. VLAN 1 is untagged on that port (native management VLAN), while VLANs 10, 20, 30, and 40 are tagged. Do not configure VLAN 1 as tagged on port 1 for this OpenWrt configuration. The laptop's port 8 is an untagged VLAN 1 access port. ISP, AP, and Vendo access ports are untagged members of only their assigned VLAN.

The switch's management address in the tested setup is **10.0.0.231**, obtained on VLAN 30. The OpenWrt mini-PC's management interface is **192.168.1.1/24** on VLAN 1; the customer gateway is **10.0.0.1/24** on VLAN 30. These are different devices and addresses. The switch management IP may differ if your DHCP lease or switch configuration changes.

### General switch requirements

- The mini-PC uplink must carry VLAN 1 untagged and VLANs 10/20/30/40 tagged, matching the OpenWrt bridge VLAN configuration below.
- Each access port must be untagged in its assigned VLAN, with its PVID set to that same VLAN.
- Do not place customer APs or vendos on either ISP access VLAN.
- Keep customer VLAN 30 and Vendo VLAN 40 separate. Do not add VLAN membership or routing that bridges either network into the management VLAN.
- Apply and save the switch configuration after checking the port membership and PVIDs. A mismatch between the switch's tagging and OpenWrt's bridge VLAN configuration can make the mini-PC or connected devices unreachable.

## 3. Provision OpenWrt with the first-boot script

The repository script `scripts/monitoring_librefi_v7.sh` provisions the OpenWrt network, DHCP, DNS, firewall and LuCI settings. It installs LuCI if it is missing (using `apk` on OpenWrt 25.12, with an `opkg` fallback).

Before running it:

- Configure the TL-SG108E VLANs manually as described above.
- Connect the mini-PC trunk NIC to the switch.
- Make sure VLAN 1 is untagged/PVID 1 on the mini-PC trunk and management-laptop port.
- Make sure VLAN 10 is tagged on the mini-PC trunk and the ISP 1 access port is untagged/PVID 10. WAN1 must provide an IPv4 lease and default route so LuCI can be installed.
- Confirm the mini-PC NIC name. The script defaults to `eth0`; change it if OpenWrt uses another name.

Run these commands from the OpenWrt shell as root. Prefer the mini-PC's local console (monitor and keyboard): the script restarts networking, which can disconnect an SSH session while it is running.

```sh
wget -O /root/monitoring_librefi_v7.sh https://raw.githubusercontent.com/roronn/LibreFi/multivendo_monitoring/scripts/monitoring_librefi_v7.sh
chmod 755 /root/monitoring_librefi_v7.sh
UPLINK_DEV=eth0 /root/monitoring_librefi_v7.sh
```

The script backs up the existing network, DHCP, firewall and uHTTPd configuration under `/root/monitoring_librefi_v7-backup-*`. It applies the network VLAN configuration first, waits up to 30 seconds for WAN1 DHCP/default routing, installs LuCI if needed, then applies DHCP, DNS, firewall and management-only LuCI HTTP on port 8081.

If WAN1 does not obtain an IPv4 lease, the script stops before package installation. Check the switch VLAN 10 membership, ISP connection and NIC name before rerunning it.

The script does **not** configure the TL-SG108E, install the LibreFi executable/service, create per-Vendo static DHCP reservations, or configure/apply mwan3. Those remain separate steps.

### Network interfaces

Create VLAN devices on the mini-PC port connected to the switch trunk. The exact Linux device names depend on the mini-PC NIC and the OpenWrt bridge configuration. Common names are `br-lan.10`, `br-lan.20`, `br-lan.30`, and `br-lan.40`; use the names actually shown by OpenWrt.

Create these logical interfaces:

| OpenWrt logical interface | VLAN device | Protocol | IPv4 address |
|---|---|---|---|
| `lan` (management) | `br-lan.1` | Static | `192.168.1.1/24` |
| `wan` | `br-lan.10` | DHCP client | From ISP 1 |
| `wan2` | `br-lan.20` | DHCP client | From ISP 2 |
| `lan30` (customer) | `br-lan.30` | Static | `10.0.0.1/24` |
| `vendo` | `br-lan.40` | Static | `10.40.0.1/24` |

With the provisioning script, the customer interface's Linux L3 device is `br-lan.30`. LibreFi detects this from OpenWrt's `lan30` interface status; the Admin page displays it read-only. Do not use the management interface `br-lan.1` or the physical Ethernet port.

### DHCP and DNS

The script creates these DHCP scopes:

| Scope | Start | Limit | DNS server advertised to clients |
|---|---:|---:|---|
| Management (`lan`) | 100 | 150 | `192.168.1.1` |
| Customer (`lan30`) | 100 | 150 | `10.0.0.1` |
| Vendo (`vendo`) | 100 | 150 | `10.40.0.1` |

This gives customer leases in `10.0.0.100–10.0.0.249` and Vendo leases in `10.40.0.100–10.40.0.249`. Add each Vendo's static MAC/IP reservation manually in OpenWrt using the reference information shown in Admin → Vendos.

Configure the OpenWrt dnsmasq service to:

- Listen on DNS port **5353** (not port 53) on the management, customer, and Vendo router addresses.
- Management DHCP advertises `192.168.1.1` as DNS on standard port 53. The provisioning script adds a management-zone firewall DNAT redirect from TCP/UDP 53 to `192.168.1.1:5353`, so management clients can use the advertised DNS address without specifying a custom port.
- Customer and Vendo DNS requests are redirected by LibreFi's runtime captive-portal rules from port 53 to the detected customer/Vendo gateway address and listener port.
- Use `1.1.1.1` and `8.8.8.8` as upstream resolvers, or other upstream resolvers configured directly in OpenWrt.
- Disable reading upstream resolvers from `resolv.conf` if you are specifying upstream servers explicitly.
- Advertise the appropriate gateway as the DNS server for each DHCP scope.
- Add dnsmasq address overrides pointing the following captive-portal connectivity-check hostnames to `10.0.0.1`:

  ```
  connectivitycheck.gstatic.com
  connectivitycheck.android.com
  clients1.google.com
  clients3.google.com
  clients4.google.com
  play.googleapis.com
  developers.google.cn
  g.cn
  captive.apple.com
  www.apple.com
  www.appleiphonecell.com
  www.airport.us
  www.itools.info
  www.ibook.info
  www.thinkdifferent.us
  msftconnecttest.com
  www.msftconnecttest.com
  ipv6.msftconnecttest.com
  www.msftncsi.com
  ipv6.msftncsi.com
  detectportal.firefox.com
  connect.rom.miui.com
  connectivitycheck.platform.hicloud.com
  connectivitycheck.oppomobile.com
  wifi.vivo.com.cn
  conn1.samsung.com
  conn2.samsung.com
  ```

The portal DNS listener port and upstream resolvers shown in Admin → Settings → Installation Network are read directly from OpenWrt dnsmasq. LibreFi's runtime nftables rules redirect customer DNS requests from port 53 to the detected customer gateway and DNS listener port. If the OpenWrt logical interface named `vendo` exists, LibreFi also redirects Vendo DNS requests to `10.40.0.1` on the same detected listener port (default `5353`).

### Firewall, NAT and isolation

The script creates WAN masquerading, customer/Vendo outbound forwarding, separation between the customer and Vendo zones, and DHCP/DNS/HTTP access rules. Review the resulting firewall before deployment. Vendo devices should use the Vendo WebSocket endpoint, not the Admin panel.

LibreFi's Admin source-IP policy permits the configured management subnet and customer portal subnet. The defaults in this installation are management `192.168.1.0/24` and customer `10.0.0.0/24`; the Vendo subnet `10.40.0.0/24` is not authorized. This is an application-level check, separate from OpenWrt firewall policy. A management laptop must be connected to VLAN 1 and have network-layer reachability to the mini-PC's management IP. Do not create customer-to-management or Vendo-to-management forwarding to enable Admin access.

OpenWrt's firewall handles WAN forwarding and masquerading. LibreFi installs only its own runtime captive-portal redirect and access-control nftables rules; it does not create firewall zones, forwarding rules, or WAN NAT.

### LuCI and mwan3

LibreFi serves the customer portal and Admin panel on TCP port 80. The provisioning script installs LuCI if missing and binds its HTTP listener to `192.168.1.1:8081`, clearing the HTTPS listener so LuCI is available only through the management HTTP address.

If using two ISPs:

1. Configure the `wan` and `wan2` logical interfaces in OpenWrt, including their physical devices, VLANs, and upstream protocols.
2. Include both WAN interfaces in the WAN firewall zone with masquerading enabled.
3. In Admin → Settings → Multi-ISP, install the official mwan3 package if it is not already installed.
4. Add the ISP entries, choose the corresponding logical interfaces, set weights/backup roles, and click **Apply**.

Admin → Settings → Multi-ISP manages the saved ISP profile and applies it through OpenWrt's `mwan3` service. When you click **Apply**, LibreFi backs up the existing `/etc/config/mwan3`, generates the new configuration, validates the selected interfaces, restarts mwan3, and restores the previous configuration if applying fails. The **Routing Status** card reports the installed service and active routing state.

LibreFi does not create WAN VLANs, firewall zones, forwarding rules, or WAN masquerading. Configure each ISP's logical interface in OpenWrt first and include it in the WAN firewall zone with masquerading enabled. LibreFi rejects selected interfaces that are missing or are not assigned exclusively to the WAN zone.

## 4. Install LibreFi

Connect the mini PC's customer VLAN interface to the managed switch trunk and make sure you can reach the mini PC over SSH before changing its network configuration.

From your computer, copy the downloaded executable to the mini PC. Replace the address if your initial OpenWrt management address is different:

```sh
scp librefi root@10.0.0.1:/usr/bin/librefi
```

Then SSH into OpenWrt and create the service:

```sh
chmod 755 /usr/bin/librefi
mkdir -p /etc/librefi

cat > /etc/init.d/librefi <<'EOF'
#!/bin/sh /etc/rc.common
START=99
STOP=10
USE_PROCD=1

start_service() {
    procd_open_instance
    procd_set_param command /usr/bin/librefi
    procd_set_param respawn
    procd_close_instance
}
EOF

chmod 755 /etc/init.d/librefi
/etc/init.d/librefi enable
/etc/init.d/librefi start
```

LibreFi creates its database automatically at:

```
/etc/librefi/data.redb
```

**Do not delete or replace this database when updating the executable.** It contains the Admin password, settings, vouchers, customer sessions, vendo registrations, and monitoring records.

## 5. First login and LibreFi settings

1. Connect the Admin laptop to the management network on VLAN 1 (for the documented layout, `192.168.1.0/24`).
2. Open `http://192.168.1.1/admin`. Initial Admin password setup is intentionally restricted to the management subnet or the local console; it cannot be completed from the customer AP network.
3. Create the Admin password. It must be 12–128 characters. After setup, Admin login is available from the configured management and customer portal subnets, subject to the application and firewall policies.
4. Open Admin → Settings → Installation Network. The page reads the customer interface, gateway, netmask, DHCP pool, DNS listener port, upstream resolvers, management IP/netmask, and LuCI address directly from OpenWrt. These values are read-only. The management subnet is detected from the active OpenWrt `lan` interface; the customer subnet is detected from `lan30`.
5. To change them, use LuCI → Network → Interfaces to edit `lan30`, and Network → DHCP and DNS to edit the customer DHCP pool, advertised DNS address, dnsmasq listener port, upstream resolvers, and captive-portal hostname address overrides. If changing the customer subnet or DNS port, also update the matching customer-zone DNS allow rule under Network → Firewall. Apply the changes in LuCI.
6. Return to Installation Network and select **Refresh**. LibreFi reads the updated OpenWrt values and synchronizes its own captive-portal runtime nftables rules. The refresh does not edit OpenWrt configuration.
7. In Admin → Settings → Multi-ISP, configure the WAN interfaces and weights, then click **Apply**. Confirm the Routing Status card reports active mwan3 rules.
8. In Admin → Vendos, enter each controller's MAC address and reference IP. Create the matching static DHCP reservation manually in OpenWrt.

QoS remains an optional explicit LibreFi feature. Applying QoS writes LibreFi's rate-limit nftables include and reloads the OpenWrt firewall; saved QoS settings are restored when LibreFi starts. Leave all QoS limits at 0 if you do not want LibreFi to manage rate limits. This is separate from VLAN, WAN, DHCP, DNS and mwan3 provisioning.

## 6. Verify before connecting customers

On OpenWrt, check the service and LibreFi runtime firewall table:

```sh
pgrep -af librefi
logread | grep -i librefi
nft list table inet librefi
```

Check the manually configured interfaces and services:

```sh
ubus call network.interface.lan status
ubus call network.interface.wan status
ubus call network.interface.wan2 status
ubus call network.interface.vendo status
mwan3 status
```

From a laptop connected to the management VLAN (VLAN 1), verify `http://192.168.1.1/admin` opens the Admin panel. Then, from a test device on VLAN 30, verify:

- `http://10.0.0.1` opens the NetSnop PisoWifi customer page.
- `http://10.0.0.1/admin` opens the Admin panel.
- An uncredited client is redirected to the portal and cannot browse through the WAN.
- A test voucher or coin payment grants Internet access.
- Pausing and resuming a session updates access correctly.
- A device on VLAN 40 can reach LibreFi's Vendo endpoint, but cannot access the customer LAN.
- Both ISP links and failover/balancing behave as configured in OpenWrt.

Test with one AP and one Vendo first. Verify the physical coin acceptor and controller firmware with small test transactions before opening the service to customers.

## 7. Updating LibreFi

Download the new `librefi-openwrt-x86_64` artifact from a successful workflow run. Copy it to a temporary filename first:

```sh
scp librefi root@10.0.0.1:/usr/bin/librefi.new
```

On OpenWrt:

```sh
chmod 755 /usr/bin/librefi.new
/etc/init.d/librefi stop
mv /usr/bin/librefi /usr/bin/librefi.previous
mv /usr/bin/librefi.new /usr/bin/librefi
/etc/init.d/librefi start
```

Keep `/etc/librefi/data.redb` in place. If the new executable does not start, restore the previous binary:

```sh
/etc/init.d/librefi stop
mv /usr/bin/librefi /usr/bin/librefi.failed
mv /usr/bin/librefi.previous /usr/bin/librefi
/etc/init.d/librefi start
```

## Automated checks and hardware testing

The Rust workflow formats and compiles the application, builds the OpenWrt x86-64 musl release binary, runs unit tests, compiles all test targets, and runs the Windows API integration tests. The frontend workflow rebuilds and embeds the React application.

CI cannot test the actual mini-PC NIC mapping, managed-switch VLAN membership, OpenWrt firewall behavior, access points, Vendo controllers, or coin acceptor. Those require the first-boot checks above on the physical installation.
