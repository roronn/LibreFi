import { useState } from "react";
import SwitchMonitoring from "./SwitchMonitoring";
import { Button } from "../ui/button";
import { Input } from "../ui/input";
import { Label } from "../ui/label";
import { Loader2, RefreshCw } from "lucide-react";

type SwitchStatus = {
    switch_ip: string;
    ports: Array<{ if_index: number; port: string; link: string; speed_mbps: number | null; pvid: number | null; learned_mac: string | null; learned_mac_count: number; vlan_membership: string }>;
    notes: string[];
};

export default function AdminSwitchMonitoring() {
    const [switchIp, setSwitchIp] = useState("");
    const [switchCommunity, setSwitchCommunity] = useState("");
    const [switchLoading, setSwitchLoading] = useState(false);
    const [switchError, setSwitchError] = useState("");
    const [switchStatus, setSwitchStatus] = useState<SwitchStatus | null>(null);

    async function refreshSwitchStatus() {
        if (!switchIp.trim() || !switchCommunity) {
            setSwitchError("Enter the switch management IP and read-only SNMP community.");
            return;
        }
        setSwitchLoading(true);
        setSwitchError("");
        try {
            const response = await fetch("/api/admin/switch/monitor", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ switch_ip: switchIp.trim(), community: switchCommunity }),
            });
            const data = await response.json();
            if (!response.ok || !data.ok) throw new Error(data.error || `SNMP request failed (HTTP ${response.status})`);
            setSwitchStatus(data);
        } catch (error) {
            setSwitchStatus(null);
            setSwitchError(error instanceof Error ? error.message : "Could not query the switch.");
        } finally {
            setSwitchLoading(false);
        }
    }

    return (
        <div className="mx-auto flex max-w-5xl flex-col gap-5 p-4 pt-0 pb-24">
            <SwitchMonitoring />
            <section className="rounded-xl border border-border p-5 flex flex-col gap-4">
                <div>
                    <h2 className="text-lg font-semibold">Remote Switch Monitoring — Read-only</h2>
                    <p className="text-sm text-foreground/60">Protocol-independent monitoring interface. SNMP v2c is currently the available remote-switch provider; credentials are request-scoped and are not saved by LibreFi.</p>
                </div>
                <div className="grid gap-3 sm:grid-cols-[1fr_1fr_auto] sm:items-end">
                    <div className="space-y-1.5">
                        <Label htmlFor="managed-switch-ip">Switch management IP</Label>
                        <Input id="managed-switch-ip" value={switchIp} placeholder="e.g. 192.168.1.2" onChange={(event) => setSwitchIp(event.target.value)} />
                    </div>
                    <div className="space-y-1.5">
                        <Label htmlFor="managed-switch-community">Read-only SNMP community</Label>
                        <Input id="managed-switch-community" type="password" autoComplete="off" value={switchCommunity} placeholder="SNMP community" onChange={(event) => setSwitchCommunity(event.target.value)} />
                    </div>
                    <Button type="button" variant="outline" onClick={() => void refreshSwitchStatus()} disabled={switchLoading}>
                        {switchLoading ? <Loader2 className="mr-2 animate-spin" size={15} /> : <RefreshCw className="mr-2" size={15} />} Refresh
                    </Button>
                </div>
                {switchError && <p role="alert" className="rounded-md bg-destructive/10 p-3 text-sm text-destructive">{switchError}</p>}
                {switchStatus && <div className="flex flex-col gap-3">
                    <p className="text-xs text-foreground/60">Switch: {switchStatus.switch_ip} · {switchStatus.ports.length} physical Ethernet interfaces discovered</p>
                    <div className="overflow-x-auto rounded-md border border-border">
                        <table className="w-full min-w-[720px] text-sm">
                            <thead className="bg-muted text-left"><tr>
                                <th className="p-3 font-medium">Port</th><th className="p-3 font-medium">Link</th><th className="p-3 font-medium">Speed</th><th className="p-3 font-medium">PVID</th><th className="p-3 font-medium">Learned MAC</th><th className="p-3 font-medium">VLAN membership</th>
                            </tr></thead>
                            <tbody>{switchStatus.ports.map(port => <tr key={port.if_index} className="border-t border-border">
                                <td className="p-3 font-medium">{port.port}</td><td className="p-3">{port.link === "up" ? "Up" : port.link === "down" ? "Down" : "Unknown"}</td>
                                <td className="p-3">{port.speed_mbps ? `${port.speed_mbps} Mbps` : "Unavailable"}</td><td className="p-3">{port.pvid ?? "Unavailable"}</td>
                                <td className="p-3 font-mono text-xs">{port.learned_mac || (port.learned_mac_count > 1 ? `${port.learned_mac_count} learned (not listed)` : "Unavailable")}</td>
                                <td className="p-3 text-xs">{port.vlan_membership}</td>
                            </tr>)}</tbody>
                        </table>
                    </div>
                    {switchStatus.notes.map((note, index) => <p key={index} className="text-xs text-foreground/50">{note}</p>)}
                </div>}
                {!switchStatus && !switchError && <p className="text-xs text-foreground/50">No switch data loaded. This provider requires SNMP v2c on the switch and the OpenWrt snmp-utils client. Switches without SNMP support need another compatible read-only management interface.</p>}
            </section>
        </div>
    );
}
