# LibreFi — OpenWrt x86-64 Mini PC Installation

This guide is for the `multivendo_monitoring` branch and OpenWrt 25.12.x on an x86-64 EFI mini PC.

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

Configure the TP-Link managed switch manually. Do not use LibreFi to create VLANs.

| VLAN | Purpose | Mini-PC trunk | Access ports |
|---|---|---|---|
| 10 | ISP 1 WAN | Tagged | ISP 1 modem/router port untagged, PVID 10 |
| 20 | ISP 2 WAN | Tagged | ISP 2 modem/router port untagged, PVID 20 |
| 30 | Customer Wi-Fi/AP network | Tagged | Customer AP ports untagged, PVID 30 |
| 40 | Vendo network | Tagged | Vendo ports untagged, PVID 40 |

Use the actual switch port numbers for your cabling. The mini-PC uplink must carry all four VLANs tagged. Do not place customer APs or vendos on the ISP access VLANs.

Set each access port's PVID to its matching VLAN. Keep VLAN membership and port isolation consistent with the separation you want between customer devices and vendos.

## 3. Configure OpenWrt manually

Before installing LibreFi, confirm the OpenWrt image has the standard `ip`, `uci`, `ubus`, `nft`, and `dnsmasq` commands/services. Use LuCI's System → Software page to install missing packages. For dual-ISP routing, also install the OpenWrt `mwan3` package and its `iptables-nft` dependency. LuCI is optional, but if installed its HTTP listener must be moved to port 8081.

LibreFi does **not** provision OpenWrt infrastructure. Configure the VLAN devices, logical interfaces, DHCP, DNS, firewall zones, WAN NAT, LuCI listener and mwan3 in OpenWrt before starting LibreFi.

### Network interfaces

Create VLAN devices on the mini-PC port connected to the switch trunk. The exact Linux device names depend on the mini-PC NIC and the OpenWrt bridge configuration. Common names are `br-lan.10`, `br-lan.20`, `br-lan.30`, and `br-lan.40`; use the names actually shown by OpenWrt.

Create these logical interfaces:

| OpenWrt logical interface | VLAN device | Protocol | IPv4 address |
|---|---|---|---|
| `wan` | VLAN 10 device | DHCP client | From ISP 1 |
| `wan2` | VLAN 20 device | DHCP client | From ISP 2 |
| `lan` | VLAN 30 device | Static | `10.0.0.1/24` |
| `vendo` | VLAN 40 device | Static | `10.40.0.1/24` |

The customer interface's Linux L3 device is what you must enter in LibreFi's **Customer LAN interface** field. It may be `br-lan.30`, `vlan30`, or another device name depending on your OpenWrt configuration. Do not assume the physical Ethernet port or bridge parent is the L3 interface.

### DHCP and DNS

Configure DHCP scopes manually in OpenWrt:

| Scope | Start | Limit | DNS server advertised to clients |
|---|---:|---:|---|
| Customer (`lan`) | 100 | 150 | `10.0.0.1` |
| Vendo (`vendo`) | 100 | 150 | `10.40.0.1` |

This gives customer leases in `10.0.0.100–10.0.0.249` and Vendo leases in `10.40.0.100–10.40.0.249`. Add each Vendo's static MAC/IP reservation manually in OpenWrt using the reference information shown in Admin → Vendos.

Configure the OpenWrt dnsmasq service to:

- Listen on DNS port **5353** (not port 53) on both the customer and Vendo router addresses.
- Use `1.1.1.1` and `8.8.8.8` as upstream resolvers, or the resolvers you choose in LibreFi Admin.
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

The portal DNS listener port and upstream resolvers in Admin → Settings must match the dnsmasq settings you configure manually. LibreFi's runtime nftables rules redirect customer DNS requests from port 53 to `10.0.0.1:5353`. If the OpenWrt logical interface named `vendo` exists, LibreFi also redirects Vendo DNS requests to `10.40.0.1` on the same configured listener port (default `5353`).

### Firewall, NAT and isolation

Configure OpenWrt firewall zones and forwarding manually:

- Put `wan` and `wan2` in the WAN zone and enable WAN masquerading/NAT.
- Allow customer VLAN 30 to forward to the WAN zone.
- Allow Vendo VLAN 40 to forward to the WAN zone if the controllers need Internet access.
- Do not allow Vendo VLAN 40 to initiate connections to customer VLAN 30.
- Allow customer and Vendo clients to reach the router's LibreFi HTTP service on TCP port 80.
- Allow DNS access to the router's dnsmasq listener on TCP/UDP port 5353 from the customer and Vendo networks.
- Keep Admin access restricted to the customer LAN. Vendo devices should use the Vendo WebSocket endpoint, not the Admin panel.

OpenWrt's firewall handles WAN forwarding and masquerading. LibreFi installs only its own runtime captive-portal redirect and access-control nftables rules; it does not create firewall zones, forwarding rules, or WAN NAT.

### LuCI and mwan3

LibreFi serves the customer portal and Admin panel on TCP port 80. If LuCI's uhttpd HTTP listener is installed, move its HTTP listener to **8081** manually in OpenWrt to avoid a port conflict. Do not rely on LibreFi to change uhttpd.

If using two ISPs:

1. Install the OpenWrt `mwan3` package and its required dependencies.
2. Configure the `wan` and `wan2` interfaces, tracking targets, policies, rules, weights, and failback behavior manually in OpenWrt.
3. Include both WAN interfaces in the WAN firewall zone with masquerading enabled.
4. Enable and start mwan3 in OpenWrt.

Admin → Settings → Multi-ISP Reference Settings stores interface names and reference weights for LibreFi's runtime interface selection. It does **not** write `/etc/config/mwan3` or apply routing. The Multi-ISP Routing Status card is read-only.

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

1. Connect a test phone or laptop to an AP on VLAN 30.
2. Open `http://10.0.0.1/admin`.
3. On first login, create the Admin password. It must be 12–128 characters.
4. Open Admin → Settings → Installation Network.
5. Set the Customer LAN interface to the actual Linux L3 device for VLAN 30. Set the gateway to `10.0.0.1`, netmask to `255.255.255.0`, DNS port to `5353`, and upstream resolvers to the same values configured in dnsmasq.
6. Save. Restart LibreFi to load changed settings. Saving these settings does not change OpenWrt network interfaces, DHCP, DNS, firewall, LuCI or mwan3.
7. In Admin → Settings → Multi-ISP Reference Settings, record `wan` and `wan2` if both are used. Configure the actual routing separately in OpenWrt.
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

From a test device on VLAN 30, verify:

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
