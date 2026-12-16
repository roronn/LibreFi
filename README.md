# LibreFi

An open-source hotspot management system for OpenWrt routers. It provides a captive portal, voucher-based access, coinslot integration, QoS per-user bandwidth control, and a full admin control panel — compiled into a single self-contained binary.

> **Author:** Arnel Lopena · [@nel003](https://github.com/nel003)
> **License:** GPL-3.0

## Current deployment target

For the `multivendo_monitoring` and `multivendo_monitoring_v7` branches, the tested deployment target is **OpenWrt 25.12.x on an x86-64 EFI mini PC**. Follow the [OpenWrt x86-64 Mini PC Installation Guide](docs/OPENWRT_X86_64_MINIPC_INSTALL.md) for the tested binary, first-boot setup, network configuration, and updates.

The generic MIPS/ARM router examples and older `LIBREFI_KEY` instructions later in this README are legacy documentation; they do not describe the current customized mini-PC installation flow.

---

## How It Works

```
Router (OpenWrt, MIPS)
└── /usr/bin/librefi   ← single binary
    ├── Serves the React SPA (embedded via rust-embed)
    ├── Handles /api/* routes (tiny_http)
    ├── Manages users in a redb database (/etc/librefi/data.redb)
    └── Controls nftables firewall rules for access control
```

The frontend is compiled separately, then embedded into the Rust binary at build time. You only deploy one file to the router.

---

## Prerequisites

### Rust (backend + binary)

1. Install Rust via [rustup](https://rustup.rs/):
   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```

2. Install the **nightly** toolchain (required — configured in `rust-toolchain.toml`):
   ```bash
   rustup toolchain install nightly
   rustup component add rust-src --toolchain nightly
   ```

3. Verify:
   ```bash
   rustc --version   # should say nightly
   cargo --version
   ```

### Node.js (frontend)

Install **Node.js ≥ 18** from [nodejs.org](https://nodejs.org). npm comes bundled with it.

```bash
node --version   # ≥ 18
npm --version    # ≥ 9
```

---

## Step 1 — Build the Frontend

```bash
cd librefi-reactjs
npm install   # installs @noble/ciphers and refreshes npm dependency metadata
npm run build
cd ..
```

Vite outputs directly to `dist/` at the **project root** (not inside `librefi-reactjs/`). The compression plugin automatically:
- Gzips all JS and CSS assets in `dist/assets/`
- Deletes the uncompressed originals (only `.js.gz` and `.css.gz` are kept)
- Leaves `index.html` and fonts untouched

Resulting `dist/` structure:
```
dist/
├── index.html
└── assets/
    ├── index-[hash].js.gz
    └── index-[hash].css.gz
```

The backend (`rust-embed`) embeds this directory at compile time and serves `.gz` files with a `Content-Encoding: gzip` header automatically.

---

## Step 2 — Compile the Rust Backend

### A. For your own machine (development / testing)

This builds a native binary for your current OS (Linux, macOS, or Windows):

```bash
# Debug build (faster compile, bigger binary, debug output enabled)
cargo build

# Release build (optimized, smaller binary)
cargo build --release
```

Binary output:
```
target/debug/librefi         ← debug
target/release/librefi       ← release
```

Run it locally (the backend listens on port 80 by default, or set `PORT` if needed):
```bash
LIBREFI_KEY="my-dev-key-123456" ./target/debug/librefi
```

> **Dev note:** The frontend source has API calls hardcoded to `http://localhost:8000` — this is a **Docker proxy** used during development so the Vite dev server (`localhost:5173`) can reach the Rust backend (`localhost:8000`). In production the frontend is embedded in the binary and served from the same origin, so no cross-origin requests are made.

---


### B. For the OpenWrt Router (cross-compile)

OpenWrt routers run on many different CPU architectures. You need to cross-compile for the correct target.

#### 1. Find your router's architecture

SSH into the router and run:

```bash
uname -m
cat /proc/cpuinfo | grep "cpu model\|system type\|machine"
```

Then map the output to the correct Rust target:

| `uname -m` output | CPU family | Rust target |
|--------------------|------------|-------------|
| `mips` | MIPS 32-bit big-endian (e.g. TP-Link, Netgear WNR) | `mips-unknown-linux-musl` |
| `mipsel` | MIPS 32-bit little-endian (e.g. TP-Link Archer, MT7621) | `mipsel-unknown-linux-musl` |
| `mips64` | MIPS 64-bit big-endian | `mips64-unknown-linux-muslabi64` |
| `armv7l` | ARM 32-bit (e.g. RPi 2, Linksys WRT) | `armv7-unknown-linux-musleabihf` |
| `aarch64` | ARM 64-bit (e.g. RPi 4, GL.iNet AXT1800) | `aarch64-unknown-linux-musl` |
| `x86_64` | x86 64-bit (e.g. PC Engines APU, x86 routers) | `x86_64-unknown-linux-musl` |

> You can also check the [OpenWrt Table of Hardware](https://openwrt.org/toh/start) — search for your device and look at the **Architecture** column.

#### 2. Install Docker

- [Docker Desktop](https://www.docker.com/products/docker-desktop/) (Windows/macOS)
- Or Docker Engine on Linux

Make sure Docker is running before the next step.

#### 3. Install `cross`

```bash
cargo install cross --git https://github.com/cross-rs/cross
```

#### 4. Cross-compile

Replace `<TARGET>` with the Rust target for your router from the table above:

```bash
cross build --release --target <TARGET>
```

**Example for a MIPS router (TP-Link, Netgear):**
```bash
cross build --release --target mips-unknown-linux-musl
```

**Example for a MIPSEL router (MT7621, TP-Link Archer):**
```bash
cross build --release --target mipsel-unknown-linux-musl
```

**Example for an ARM64 router (GL.iNet AXT1800, RPi 4):**
```bash
cross build --release --target aarch64-unknown-linux-musl
```

> **Note:** `Cross.toml` in the project root is pre-configured for `mips-unknown-linux-musl`. For other targets, `cross` will pull the appropriate Docker image automatically on first run.

Binary output:
```
target/<TARGET>/release/librefi
```

Check the binary size (should be ~2–4 MB after stripping):
```bash
ls -lh target/<TARGET>/release/librefi
```

---

> [!CAUTION]
> **Before running the binary — read this first.**
>
> This customized deployment uses separate OpenWrt networks:
>
> | Network | Example subnet | Purpose |
> |---|---|---|
> | Management (VLAN 1) | `192.168.1.0/24` | Admin laptop and LuCI |
> | Customer (VLAN 30) | `10.0.0.0/24` | Captive portal and Wi-Fi clients |
> | Vendo (VLAN 40) | `10.40.0.0/24` | Vendo controllers |
>
> - LibreFi Admin allows requests from the configured management subnet and customer portal subnet. The Vendo subnet is not authorized for Admin access.
> - OpenWrt firewall policy must independently allow the management laptop to reach the mini-PC's LibreFi HTTP service. The application subnet check does not create firewall rules or VLAN access.
> - LuCI is available on the management IP at TCP port 8081 when installed and configured.
> - Keep customer and Vendo networks isolated from the management network. Do not add customer-to-management or Vendo-to-management forwarding just to enable Admin access.
>
> Follow the [OpenWrt x86-64 Mini PC Installation Guide](docs/OPENWRT_X86_64_MINIPC_INSTALL.md) for the tested VLAN and firewall layout.

## Step 3 — Deploy to the Router

### 1. Copy the binary

```bash
scp target/<TARGET>/release/librefi root@<router-ip>:/usr/bin/librefi
chmod +x /usr/bin/librefi

```

### 2. Set the admin encryption key

The binary **will not start** without `LIBREFI_KEY` set to a strong value (≥ 16 characters). This key encrypts all admin API communication.

Create `/etc/librefi.env`:
```sh
LIBREFI_KEY=change-this-to-a-strong-secret-key
```

Or export it directly in your init script.

### 3. Create an OpenWrt init script

`/etc/init.d/librefi`:
```sh
#!/bin/sh /etc/rc.common
START=99
STOP=10

start() {
    export LIBREFI_DEBUG="false" #true
    export LIBREFI_KEY="change-this-to-a-strong-secret-key"
    procd_open_instance
    procd_set_param command /usr/bin/librefi
    procd_set_param respawn
    procd_close_instance
}

stop() {
    killall librefi
}
```

Enable and start:
```bash
chmod +x /etc/init.d/librefi
/etc/init.d/librefi enable
/etc/init.d/librefi start
```

### 4. Verify

Open a browser from a device connected to the router's LAN and navigate to `http://10.0.0.1`. You should see the LibreFi captive portal.

---

### OpenWrt Management (LuCI)

LibreFi serves the captive portal and Admin panel on HTTP port **80**. When LibreFi starts on OpenWrt, it checks for the native `uhttpd` service and moves its HTTP listener to **8081** so LuCI does not conflict with LibreFi. The setting is saved in OpenWrt's `uhttpd` UCI configuration and only restarts `uhttpd` when a change is needed.

Open LuCI at:

```text
http://10.0.0.1:8081/cgi-bin/luci/
```

This changes only LuCI's HTTP listener; it does not open LuCI to the WAN firewall or alter HTTPS settings. The Admin menu's **OpenWrt Management** link uses this address. If LuCI/uhttpd is not installed, LibreFi skips this step.

---

## Step 4 — Admin Access

The Admin panel is served at `http://<LibreFi-IP>/admin`. In the documented mini-PC layout:

- Management laptop: `http://192.168.1.1/admin`
- Customer network: `http://10.0.0.1/admin`

Admin source-IP authorization allows only:
- The configured management subnet (default `192.168.1.0/24`).
- The configured customer portal subnet (default `10.0.0.0/24`).
- Localhost.

The Vendo subnet (default `10.40.0.0/24`) is not authorized. This application check does not create OpenWrt firewall rules or bridge VLANs; the management laptop must already be able to reach the mini-PC's HTTP service through the management VLAN. Do not add customer-to-management or Vendo-to-management forwarding to make Admin work.

The management IP and netmask are detected from the active OpenWrt `lan` interface. The customer IP and netmask are detected from `lan30`. Older saved database configurations receive default management values (`192.168.1.1/24`) when the new fields are absent.

- Create the Admin password on first login; it is stored in LibreFi's database.
- Admin login sessions are separate from source-subnet authorization.
- The login page distinguishes incorrect credentials (`401`) from a network policy block (`403`).
- Keep `/etc/librefi/data.redb` when updating the binary; it contains Admin credentials and application data.
---

## Running Integration Tests

Tests require a running backend. Start the backend first, then:

```bash
cargo test -- --test-threads=1
```

> Tests are in `tests/api_tests.rs` and cover all admin endpoints.

---

## Rebuilding After Changes

| Changed | Run |
|---------|-----|
| Frontend only | `cd librefi-reactjs && npm run build && cd .. && cargo build --release` |
| Backend only | `cargo build --release` |
| Both | Build frontend first, then Rust |
| For router | Replace `cargo build` with `cross build --release --target mips-unknown-linux-musl` |

---

## Project Structure

```
librefi/
├── src/                        # Rust backend source
│   ├── main.rs                 # Entry point, route registration
│   ├── network/server.rs       # HTTP server (tiny_http wrapper)
│   ├── routes/
│   │   ├── admin/              # Admin API routes (auth, users, rates, qos, wifi…)
│   │   ├── redeem.rs           # Voucher redemption
│   │   ├── init.rs             # User session init
│   │   ├── play_pause.rs       # Pause/resume user
│   │   └── coin.rs             # Coinslot webhook
│   └── utils/
│       ├── db.rs               # redb database + models
│       ├── crypto.rs           # AES-256-GCM
│       └── setup_captive_portal.rs  # nftables helpers
├── librefi-reactjs/            # React frontend (Vite + Tailwind)
├── tests/api_tests.rs          # Integration tests
├── Cross.toml                  # cross-rs config for MIPS
├── rust-toolchain.toml         # Pins Rust nightly
├── Cargo.toml
└── ROUTES.md                   # Full API reference
```

---

## API Reference

See [`ROUTES.md`](./ROUTES.md) for a full description of every endpoint, request format, and response schema.

---

## License

GPL-3.0 — see [LICENSE](./LICENSE).
