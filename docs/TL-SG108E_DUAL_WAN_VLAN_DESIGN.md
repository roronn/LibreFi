# LibreFi — TL-SG108E Dual-ISP VLAN Design

**Status: proposed design; not yet applied or implemented in LibreFi.**

This document records the agreed physical port layout and the proposed VLAN plan for the OpenWrt x86-64 mini PC with one Ethernet port and a TP-Link TL-SG108E managed switch.

Do not apply the VLAN table until the switch hardware revision, switch-management VLAN behavior, OpenWrt NIC name, and LibreFi dual-WAN support have been verified.

## 1. Confirmed physical port layout

| TL-SG108E port | Connected device | Intended role |
|---:|---|---|
| 1 | OpenWrt mini PC | 802.1Q tagged trunk to the single Ethernet NIC |
| 2 | ISP 1 modem/router LAN | WAN 1 |
| 3 | ISP 2 modem/router LAN | WAN 2 |
| 4 | Vendo 1 (WT32-ETH01) | Vendo network |
| 5 | AP 1 | Customer Wi-Fi |
| 6 | AP 2 | Customer Wi-Fi |
| 7 | AP 3 | Customer Wi-Fi |
| 8 | Laptop Ethernet | Local administration / maintenance |

The TL-SG108E is not a PoE switch. APs that require PoE need compatible injectors or a separate PoE switch.

## 2. Proposed VLAN IDs

| VLAN ID | Name | Purpose |
|---:|---|---|
| 10 | WAN1 | Isolated uplink to ISP 1 |
| 20 | WAN2 | Isolated uplink to ISP 2 |
| 30 | LAN | Customer APs, laptop, and AP management |
| 40 | VENDO | Isolated wired network for Vendo 1 |

VLAN IDs are proposed identifiers, not yet deployed settings.

## 3. Proposed switch membership

**Tagged = keep the 802.1Q tag. Untagged = send ordinary Ethernet frames to the connected device. Not member = do not carry that VLAN on the port.**

| Port | VLAN 10 WAN1 | VLAN 20 WAN2 | VLAN 30 LAN | VLAN 40 VENDO | PVID |
|---:|---|---|---|---|---:|
| 1 — OpenWrt | Tagged | Tagged | Tagged | Tagged | 30 |
| 2 — ISP 1 | Untagged | Not member | Not member | Not member | 10 |
| 3 — ISP 2 | Not member | Untagged | Not member | Not member | 20 |
| 4 — Vendo 1 | Not member | Not member | Not member | Untagged | 40 |
| 5 — AP 1 | Not member | Not member | Untagged | Not member | 30 |
| 6 — AP 2 | Not member | Not member | Untagged | Not member | 30 |
| 7 — AP 3 | Not member | Not member | Untagged | Not member | 30 |
| 8 — Laptop | Not member | Not member | Untagged | Not member | 30 |

Port 1 carries all four VLANs tagged. Its PVID of 30 is only the classification for unexpected untagged ingress; the OpenWrt trunk should send VLAN-tagged frames.

Keep VLAN 1 out of the production data paths where the switch firmware permits it, but verify how the switch's own management IP and management VLAN work on the exact hardware revision before changing VLAN 1 membership. Do not lock yourself out of the switch.

## 4. OpenWrt responsibilities

OpenWrt must terminate the tagged VLANs on the mini PC's single Ethernet interface. The exact device name must be discovered on the installed system; do not assume it is `eth0`.

Conceptually, OpenWrt needs:

- VLAN 10 as WAN 1, using DHCP or the ISP 1 connection type.
- VLAN 20 as WAN 2, using DHCP or the ISP 2 connection type.
- VLAN 30 as the LibreFi hotspot LAN, with the configured portal gateway, DHCP, DNS, captive portal, and Admin access.
- VLAN 40 as the Vendo interface, with narrowly scoped firewall access to the LibreFi service endpoints required by the Vendo firmware.

The APs are expected to operate in AP/bridge mode with DHCP disabled. Their switch ports are untagged access ports on VLAN 30. The laptop receives an ordinary untagged LAN connection on port 8.

The Vendo is proposed on a separate VLAN 40 so customer devices cannot directly reach it. OpenWrt must explicitly permit the Vendo-to-LibreFi traffic it needs and deny unrelated access to the customer LAN and both ISP networks. Do not enable this separation until the required Vendo protocol ports and any discovery requirements have been confirmed.

## 5. Important current LibreFi code gap

The current `multivendo_monitoring` branch does **not yet implement this dual-WAN/VLAN design**:

- `NetworkConfig` currently stores one `wan_iface`, not two WAN interfaces.
- `detect_wan_iface()` detects a single WAN interface.
- `setup_captive_portal()` currently receives one WAN interface.
- The existing startup path therefore cannot configure dual-WAN failover/load balancing or the separate Vendo VLAN by itself.

The OpenWrt network and firewall configuration, and the LibreFi network settings/startup logic, must be extended before this switch layout is put into service.

Recommended first routing policy: **WAN 1 primary, WAN 2 automatic failover**. This is simpler to validate than load balancing. Load balancing can be considered later if explicitly required. The switch only separates the two ISP links; it does not perform failover.

## 6. Implementation and commissioning order

1. Confirm the exact TL-SG108E hardware version (label on the underside) and firmware version.
2. Confirm the OpenWrt mini PC's actual Ethernet device name and current OpenWrt 25.12 network model.
3. Extend LibreFi/OpenWrt configuration for WAN 1, WAN 2, LAN VLAN 30, and (after Vendo protocol review) Vendo VLAN 40.
4. Implement and test WAN 1 primary / WAN 2 failover, including firewall/NAT and DNS behavior.
5. Configure the TL-SG108E 802.1Q VLAN membership and PVIDs from this document.
6. Test one link at a time: laptop-to-Admin, each AP/captive portal, Vendo WebSocket/payment events, ISP 1, ISP 2, and WAN failover.
7. Only after all tests pass, save/export the switch configuration as a backup.

## 7. TP-Link configuration notes

On the TL-SG108E, use **VLAN → 802.1Q VLAN** to enable 802.1Q VLANs and configure tagged/untagged membership. Then use **VLAN → 802.1Q PVID Setting** to assign the PVIDs in the table above.

Do not use Port-Based VLAN or MTU VLAN for this design. The OpenWrt uplink requires multiple tagged VLANs on port 1.

The exact menu labels and management-VLAN behavior can vary by hardware revision and firmware. Confirm the device revision before following the GUI steps.

## References

- TP-Link TL-SG108E 802.1Q VLAN and PVID user guide: https://static.tp-link.com/resources/document/TL-SG108E_V1_UG.pdf
- TP-Link 802.1Q VLAN configuration guide: https://support.omadanetworks.com/sg/document/12899/
- OpenWrt network configuration and DSA/bridge VLAN documentation: https://openwrt.org/docs/guide-user/network/network_configuration

