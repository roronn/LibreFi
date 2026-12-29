# LibreFi Multi-ISP Load Balancing Design

**Status: implemented on `multivendo_monitoring`; hardware/VLAN validation remains deployment-dependent.**

LibreFi Admin will manage multiple ISP uplinks and apply the resulting configuration to OpenWrt. OpenWrt remains responsible for routing, connection tracking, health checks, NAT, load balancing, and failover. LibreFi is the management interface and configuration generator.

## 1. ISP entries

Support a configurable list of ISP connections rather than hard-coding WAN 1 and WAN 2. Each ISP entry should include:

- Display name (for example, ISP 1, ISP 2, ISP 3).
- OpenWrt logical interface name.
- Enabled/disabled state.
- Load-balancing weight (integer 0–100).
- Whether it may be used as a failover/backup path.
- Connection health and last status-change/failover information.

The number of configured ISP entries must be limited by the actual OpenWrt interfaces and hardware topology, not by a UI assumption that there are exactly two ISPs.

## 2. Weight normalization

Use independent weights, not independently entered percentages. Weights do not need to add up to 100.

For every enabled ISP eligible for normal load balancing:

`share_i = weight_i / sum(all eligible weights) * 100`

Examples:

| ISP weights | Normalized distribution |
|---|---|
| 20, 20 | 50%, 50% |
| 20, 20, 20 | 33.33%, 33.33%, 33.33% |
| 70, 20, 10 | 70%, 20%, 10% |
| 50, 30, 20 | 50%, 30%, 20% |

The UI should show each raw weight and its calculated share. Display rounding must not change the actual routing weights. If whole-number percentages are shown, use a deterministic largest-remainder method so the displayed values add up to exactly 100%.

Validation:
- Reject a configuration if no enabled ISP has a positive load-balancing weight.
- A disabled ISP must not participate in balancing or failover.
- A weight of zero excludes an ISP from normal load balancing.
- An enabled zero-weight ISP may still be used as a backup only when its backup option is enabled.
- Do not silently change user-entered weights when an ISP is disabled or unhealthy; show the effective distribution separately.

## 3. OpenWrt integration

Use OpenWrt's multi-WAN routing service (initial implementation target: mwan3, after confirming compatibility with the installed OpenWrt release).

LibreFi should:
1. Validate the saved ISP entries and weights.
2. Generate the corresponding OpenWrt interface, member, policy, and rule configuration.
3. Preserve the existing LAN, captive portal, DNS, firewall, and QoS configuration.
4. Apply the multi-WAN configuration through OpenWrt UCI/service controls.
5. Read back the applied configuration and runtime status.
6. Report success or the exact failure to Admin.
7. Keep a backup and restore the previous working configuration if applying the new configuration fails.

Do not shell-interpolate unvalidated interface names or other user-provided values.

## 4. Load balancing and failover behavior

- Healthy positive-weight ISPs share new connections according to their configured weights.
- Connection persistence/stickiness must be enabled so an established connection stays on its selected ISP while that path is healthy.
- Existing connections may reconnect when an ISP fails; using different public IPs across ISPs cannot make every active session survive a WAN change.
- Health checks must test actual upstream reachability, not only whether the Ethernet link is up.
- When an ISP fails, stop assigning new connections to it and redistribute traffic across the remaining healthy positive-weight ISPs.
- If all normal balancing ISPs fail, use enabled backup ISPs according to the configured backup policy.
- When a recovered ISP is stable for a configurable recovery period, return it to its configured weight gradually or according to the configured failback policy. Avoid rapid route flapping.

The configured weights are connection-distribution weights, not a guarantee that the same percentage of total bytes or measured bandwidth will pass through each ISP.

## 5. Admin UI

Add **Admin → Network → Multi-ISP** with:

- Add/remove ISP entries.
- ISP name and OpenWrt interface selection.
- Enable/disable toggle.
- Weight slider/input (0–100).
- Calculated distribution percentage.
- Optional backup eligibility.
- Automatic load balancing toggle.
- Automatic failover and failback controls.
- Per-ISP status, health-check result, and last failover event.
- Apply button with a review of the effective configuration and clear success/failure feedback.

For equal default weights, all enabled ISPs start with the same weight. For three ISPs, for example, weights 20/20/20 normalize to 33.33% each. The user does not need to manually make weights total 100.

## 6. Current LibreFi implementation

The `multivendo_monitoring` branch now includes:

- Admin API and React settings for up to five ISP entries, weights, and backup-only paths.
- Saved configuration validation and normalized connection shares.
- Official OpenWrt 25.12 `mwan3` package installation through the Admin workflow.
- Generated `/etc/config/mwan3` configuration, backup, apply, runtime status, and rollback on failure.
- Validation that every enabled ISP interface exists and belongs to the WAN firewall zone, not the LAN zone.
- Tests for weight normalization, configuration validation, generated configuration, and WAN-zone selection.

LibreFi manages mwan3 configuration and service state; OpenWrt remains responsible for WAN VLANs, firewall zones, forwarding, masquerading, tracking, and routing. The existing QoS rules remain separate and must continue to apply only to the configured customer interface.

## 7. Hardware topology dependency

The existing TL-SG108E design documents two ISP modem connections on switch ports 2 and 3 and one OpenWrt Ethernet trunk on port 1. A third ISP requires an additional physical switch port and another isolated WAN VLAN/interface. The current eight-port allocation must be revised before connecting a third ISP. VLAN IDs and port membership remain proposed until the exact switch revision and OpenWrt NIC topology are verified.

## 8. References

- OpenWrt mwan3 documentation: https://openwrt.org/docs/guide-user/network/wan/multiwan/mwan3
- OpenWrt network configuration: https://openwrt.org/docs/guide-user/network/network_configuration
