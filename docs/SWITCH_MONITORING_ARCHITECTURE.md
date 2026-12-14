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

Use LLDP neighbor data only when an LLDP agent/source is available on the managed switch or the directly connected LibreFi host. LLDP identifies adjacent network equipment; it does not provide a complete list of end devices or guarantee port status/VLAN details.

### Local network observation provider

Where supported by the host OS and network topology, correlate local bridge/forwarding information and neighbor tables. These observations are topology-dependent and must be labeled inferred unless they are direct switch forwarding-table data. Router ARP tables alone cannot reliably map arbitrary devices to physical switch ports.

### Manual identification

Provide an administrator-controlled label or identification workflow only where a supported link-state source can observe a port transition. Manual labels must remain distinct from discovered port identity.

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

Each capability should have one of: supported, unsupported, unavailable (tool/service missing), not configured, or query failed. A successful port inventory must not imply that VLAN or MAC-table access is supported.

## Implementation phases

1. Separate the normalized monitoring contract and provider result reporting from the current SNMP-specific request/UI.
2. Adapt the existing SNMP implementation to that contract without changing its read-only behavior.
3. Add LLDP as an optional provider after confirming which lightweight OpenWrt package/daemon supplies the data and whether it can report the needed local port identity.
4. Add local bridge/neighbor correlation only where it can be accurately sourced and clearly labeled.
5. Add manual identification and optional documented vendor adapters as needed.

## Acceptance criteria

- No hard-coded manufacturer, model, or port count in shared monitoring/UI logic.
- Unsupported or unavailable fields are explicit and never fabricated.
- Port list is generated from discovery results.
- MAC-to-port data is sourced from a forwarding table or clearly marked as inferred.
- AP/downstream devices are not represented as direct physical switch connections.
- Read-only behavior is verified; no write/configuration operation is introduced.
- Works without optional discovery packages installed; missing providers show a useful status.
- Does not affect Vendo Network, captive portal, payment, or session behavior.
