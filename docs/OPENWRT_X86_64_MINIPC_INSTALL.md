# LibreFi — OpenWrt x86-64 Mini PC Installation

This guide is for the `multivendo_monitoring` branch and OpenWrt 25.12.x on an x86-64 EFI mini PC.

The supported release target is **`x86_64-unknown-linux-musl`**. Do not install a Windows binary or the normal Ubuntu `x86_64-unknown-linux-gnu` binary on OpenWrt.

## 1. Get the tested binary

The GitHub Actions workflow builds the OpenWrt binary and publishes it as an artifact after the automated checks pass.

1. Open the repository's **Actions** tab.
2. Open the latest successful **Rust build and tests** run for branch `multivendo_monitoring`.
3. Download the artifact named `librefi-openwrt-x86_64`.
4. Extract the artifact. It contains the executable named `librefi`.

You can also build it from Linux or WSL with the nightly Rust toolchain:

```sh
rustup toolchain install nightly --profile minimal
rustup target add x86_64-unknown-linux-musl --toolchain nightly
cargo build --release --locked --target x86_64-unknown-linux-musl
```

The embedded frontend is already committed under `dist/`, so Node.js is not required just to build or install the backend. Frontend source changes are rebuilt by the separate **Rebuild embedded frontend** workflow.

## 2. Prepare the mini PC network

Connect the mini PC's upstream/WAN interface to your main router and its hotspot/LAN interface to your managed switch. Connect the customer access points and vendos to the hotspot LAN as appropriate.

LibreFi's default network settings are:

| Setting | Default |
|---|---|
| LAN interface | `br-lan` |
| Portal/gateway IP | `10.0.0.1` |
| LAN netmask | `255.255.255.0` |
| Captive DNS port | `5353` |
| Upstream DNS | `1.1.1.1`, `8.8.8.8` |
| WAN interface | Automatic detection |

The LAN and WAN interfaces must be different. If automatic WAN detection does not find the correct interface, set it explicitly in **Admin → Settings → Network**.

**Access point mode is important for device recognition.** Configure TP-Link access points in AP mode and converted routers in AP/bridge mode, with their DHCP servers disabled and LAN-to-LAN uplinks. This lets the mini PC see each customer's individual MAC address. If an access point runs in router/NAT mode, LibreFi may see the access point's MAC for several different phones; do not use that topology for the MAC-based cross-browser recovery behavior.

Phone private Wi-Fi MAC addresses can also change. Cross-browser recognition by MAC is therefore best-effort, not cryptographic proof of a physical device.

## 3. Install the binary

From your computer, copy the extracted executable to the mini PC (replace the IP if you changed the initial OpenWrt address):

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

LibreFi creates its database directory and database automatically at:

```
/etc/librefi/data.redb
```

**Do not delete or replace this database when updating the executable.** It contains the installation's settings, admin password, vouchers, sessions, vendo registrations, and monitoring records.

## 4. First login and configuration

1. Connect a device to the LibreFi hotspot LAN.
2. Open `http://10.0.0.1/admin`.
3. On first login, create the Admin password. It must be 12–128 characters.
4. Open **Settings → Network** and set the correct LAN interface, portal IP, netmask, DNS settings, and WAN interface for this mini PC.
5. Save the settings and reboot OpenWrt so the network changes are applied.

The initial defaults are intended to make the first setup reachable at `10.0.0.1`. If you need a different address, change it in Admin after first login and then reboot.

LibreFi configures the OpenWrt LAN/DHCP/DNS and captive-portal nftables rules at startup. The installation needs the standard OpenWrt tools and services used by that setup, including `ip`, `uci`, `ubus`, `nft`, `dnsmasq`, and the network/firewall init scripts. LuCI's `uhttpd` service is optional.

Admin access is restricted to the local device and the configured LibreFi LAN. Use the OpenWrt console or SSH for system-level recovery.

## 5. Verify the service

On OpenWrt:

```sh
pgrep -af librefi
logread | grep -i librefi
```

From a device on the hotspot LAN, verify that:

- `http://10.0.0.1` opens the NetSnop PisoWifi customer page.
- `http://10.0.0.1/admin` opens the Admin panel.
- Admin **System Health** reports the mini PC's resources.
- Admin **Network** shows the expected LAN/WAN interfaces and apply status.

## 6. Updating LibreFi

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

## Automated checks

The Rust workflow checks the edited Rust module's formatting, compiles the application, builds the OpenWrt x86-64 musl release binary, runs Rust unit tests, compiles all test targets, and runs the Windows API integration tests. These checks do not replace a first-boot test on the actual mini PC and access-point network.
