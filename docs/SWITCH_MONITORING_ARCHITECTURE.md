# Vendor-neutral Switch Monitoring Architecture

## Goal

Provide read-only monitoring for managed switches without binding LibreFi to a manufacturer, model, fixed port count, or one management protocol.

The monitoring UI consumes a normalized switch snapshot. Discovery providers are independent adapters that report only information they can actually verify.

## Design rules

- Discover interfaces dynamically; never assume an 8-, 16-, 24-, or 48-port layout.
- Read-only only. Do not change VLANs, port state, switch configuration, firmware, or credentials.
- Do not enumerate wireless clients or devices behind an access point/downstream switch as if they were directly connected to switch ports.
- Keep provider-specific protocol parsing outside the Admin UI.
- Every field carries availability/provenance so unsupported data is not represented as an empty or fabricated value.
- Keep network activity bounded and on-demand. No continuous scans or heavyweight monitoring daemon.
- Do not persist management secrets. Avoid placing secrets in logs or command-line arguments where possible.

## Normalized data model

A switch snapshot should contain:

- Switch identity: configured address and optional discovered system name/description.
- Provider results: provider name, whether it was attempted, supported capabilities, and a concise reason when unavailable.
- Dynamic ports: stable provider interface identifier, display name, link state, negotiated speed/duplex when available.
- VLAN information: PVID and tagged/untagged membership when exposed.
- Learned forwarding entries: MAC address, VLAN (if available), and physical interface/port mapping.
- Neighbor information: LLDP neighbor identity and local/remote port identifiers.
- Provenance per value: confirmed from switch, inferred from network observations, manually assigned, or unavailable.
- Timestamp and refresh/error information.

A port may have multiple learned MAC addresses. LibreFi must show these as learned behind that port and must not claim they are all directly attached devices.

## Discovery providers

### SNMP provider

The existing SNMP v2c implementation is the first provider. It should remain optional and report individual unsupported MIB capabilities without making the entire monitoring feature appear universally supported.

### LLDP provider

The optional local provider invokes `lldpcli show neighbors -f json` when `lldpd` is installed and configured on the LibreFi host. It reports the host interface carrying each advertisement and the remote chassis/port identifiers advertised by the adjacent device. It does not query or change the switch. LLDP identifies adjacent network equipment; it does not provide a complete list of switch ports, end devices, forwarding entries, or guarantee port status/VLAN details. Missing `lldpcli` is reported as unavailable, not as an empty confirmed topology.

### Local network observation provider

Where supported by the host OS and network topology, correlate local bridge/forwarding information and neighbor tables. These observations are topology-dependent and must be labeled inferred unless they are direct switch forwarding-table data. Router ARP tables alone cannot reliably map arbitrary devices to physical switch ports.

### Manual identification

The Admin panel allows persistent labels on physical LibreFi host interfaces (for example, `Uplink to managed switch — remote port 8`). These labels are metadata only and never change network configuration. A label does not convert a host NIC into a discovered switch port. Where the switch does not expose a management API or LLDP advertisement, its other physical ports cannot be identified by LibreFi.

### Future vendor/API adapters

Add a vendor or model-specific adapter only when a documented, read-only management interface exists and the generic providers cannot expose the required information. Keep such adapters isolated and optional.

## Capability reporting

Report each capability independently:

- Port inventory
- Link state
- Speed/duplex
- VLAN/PVID
- MAC forwarding table / MAC-to-port mapping
- LLDP neighbors
- Port counters

Each capability should have one of: supported, unsupported, unavailable (tool/service missing), not configured, or query failed. The local provider separately reports local-interface inventory/link/speed, LLDP neighbor availability, and the explicit lack of remote switch-wide port inventory when only LLDP is available. A successful port inventory must not imply that VLAN or MAC-table access is supported.

## Implementation phases

1. Separate the normalized monitoring contract and provider result reporting from the current SNMP-specific request/UI.
2. Adapt the existing SNMP implementation to that contract without changing its read-only behavior.
3. Add optional local LLDP discovery through `lldpcli`, plus physical LibreFi host-interface/link/speed reporting from sysfs.
4. Add persistent administrator labels for local physical interfaces; keep these labels distinct from remote switch port identity.
5. Retain the SNMP provider for remote port/VLAN/FDB data when a switch supports it; add other vendor-neutral or documented read-only adapters only when available.

## Acceptance criteria

- No hard-coded manufacturer, model, or port count in shared monitoring/UI logic.
- Unsupported or unavailable fields are explicit and never fabricated.
- Port list is generated from discovery results.
- MAC-to-port data is sourced from a forwarding table or clearly marked as inferred.
- AP/downstream devices are not represented as direct physical switch connections.
- Read-only behavior is verified; no write/configuration operation is introduced.
- Works without optional discovery packages installed; missing providers show a useful status.
- Does not affect Vendo Network, captive portal, payment, or session behavior.
