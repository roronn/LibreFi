import { useCallback, useEffect, useState } from "react";
import { Activity, Cable, Globe, Laptop, Loader2, Network, RefreshCw, Router, Server, Wifi } from "lucide-react";
import { Button } from "../ui/button";
import { toast } from "../ui/toast";

type AccessPoint = {
    ap_id: string;
    name: string;
    ip: string;
    location: string;
    enabled: boolean;
};
type Vendo = {
    vendo_id: string;
    name: string;
    enabled: boolean;
    online: boolean;
};
type ScanDevice = { ip: string; online: boolean };

const vlanInfo = [
    { id: 10, name: "ISP 1", purpose: "WAN 1" },
    { id: 20, name: "ISP 2", purpose: "WAN 2" },
    { id: 30, name: "LAN", purpose: "Customer Wi-Fi and administration" },
    { id: 40, name: "Vendo", purpose: "Coin vendo devices" },
];

const switchPorts = [
    { port: 1, name: "OpenWrt mini PC", detail: "VLAN trunk", vlans: "10, 20, 30, 40 tagged", kind: "trunk" },
    { port: 2, name: "ISP 1 modem/router", detail: "WAN 1", vlans: "VLAN 10 untagged · PVID 10", kind: "wan" },
    { port: 3, name: "ISP 2 modem/router", detail: "WAN 2", vlans: "VLAN 20 untagged · PVID 20", kind: "wan" },
    { port: 4, name: "Vendo 1", detail: "Vendo network", vlans: "VLAN 40 untagged · PVID 40", kind: "vendo" },
    { port: 5, name: "Access point 1", detail: "Customer Wi-Fi", vlans: "VLAN 30 untagged · PVID 30", kind: "ap" },
    { port: 6, name: "Access point 2", detail: "Customer Wi-Fi", vlans: "VLAN 30 untagged · PVID 30", kind: "ap" },
    { port: 7, name: "Access point 3", detail: "Customer Wi-Fi", vlans: "VLAN 30 untagged · PVID 30", kind: "ap" },
    { port: 8, name: "Admin laptop", detail: "Local administration", vlans: "VLAN 30 untagged · PVID 30", kind: "admin" },
];

function PortIcon({ kind }: { kind: string }) {
    if (kind === "trunk") return <Router size={19} />;
    if (kind === "wan") return <Globe size={19} />;
    if (kind === "vendo") return <Cable size={19} />;
    if (kind === "ap") return <Wifi size={19} />;
    return <Laptop size={19} />;
}

export default function AdminNetworkTopology() {
    const [accessPoints, setAccessPoints] = useState<AccessPoint[]>([]);
    const [vendos, setVendos] = useState<Vendo[]>([]);
    const [apReachability, setApReachability] = useState<Record<string, boolean>>({});
    const [loading, setLoading] = useState(true);
    const [checking, setChecking] = useState(false);
    const [lastChecked, setLastChecked] = useState<number | null>(null);

    const loadDevices = useCallback(async () => {
        setLoading(true);
        try {
            const apPayload = btoa(JSON.stringify({ action: "get" }));
            const vendoPayload = btoa(JSON.stringify({ action: "get" }));
            const [apResponse, vendoResponse] = await Promise.all([
                fetch(`/api/admin/access-points?payload=${encodeURIComponent(apPayload)}`),
                fetch(`/api/admin/vendos?payload=${encodeURIComponent(vendoPayload)}`),
            ]);
            const [apData, vendoData] = await Promise.all([apResponse.json(), vendoResponse.json()]);
            if (!apResponse.ok || !apData.ok) throw new Error(apData.error || "Unable to load access points.");
            if (!vendoResponse.ok || !vendoData.ok) throw new Error(vendoData.error || "Unable to load vendos.");
            setAccessPoints(apData.access_points || []);
            setVendos(vendoData.vendos || []);
        } catch (error) {
            toast.error("Network topology could not be refreshed", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Unable to load registered devices.",
            });
        } finally {
            setLoading(false);
        }
    }, []);

    useEffect(() => { void loadDevices(); }, [loadDevices]);

    async function checkAccessPoints() {
        setChecking(true);
        try {
            const response = await fetch("/api/admin/access-points/scan", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: "{}",
            });
            const data = await response.json();
            if (!response.ok || !data.ok) throw new Error(data.error || "Unable to check AP reachability.");
            const reachable = new Set<string>((data.devices || []).filter((device: ScanDevice) => device.online).map((device: ScanDevice) => device.ip));
            setApReachability(Object.fromEntries(accessPoints.map(ap => [ap.ip, reachable.has(ap.ip)])));
            setLastChecked(Date.now());
            toast.success("Access point reachability checked", { position: "top-center" });
        } catch (error) {
            toast.error("AP status check failed", {
                position: "top-center",
                description: error instanceof Error ? error.message : "LAN scan failed.",
            });
        } finally {
            setChecking(false);
        }
    }

    const enabledAps = accessPoints.filter(ap => ap.enabled);
    const enabledVendos = vendos.filter(vendo => vendo.enabled);
    const portApNames = [0, 1, 2].map(index => enabledAps[index]?.name || `Access point ${index + 1}`);
    const portVendoName = enabledVendos[0]?.name || "Vendo 1";

    return (
        <div className="mx-auto flex max-w-5xl flex-col gap-5 p-4 pt-0 pb-24">
            <section className="rounded-xl border border-border p-5 flex flex-col gap-3">
                <div className="flex items-center gap-2">
                    <Network size={20} />
                    <h2 className="text-lg font-semibold">Network topology</h2>
                </div>
                <p className="text-sm text-foreground/60">
                    Read-only reference for the agreed network layout. Configure VLANs and switch ports manually in the TP-Link TL-SG108E web interface.
                </p>
                <div className="rounded-lg border border-border bg-muted/30 p-4 flex flex-col items-center gap-2">
                    <Globe size={22} />
                    <span className="font-semibold">Internet</span>
                    <span className="text-xs text-foreground/60">ISP 1 and ISP 2</span>
                </div>
                <div className="flex justify-center"><span className="text-foreground/40">↓</span></div>
                <div className="rounded-lg border border-border p-4 flex flex-col items-center gap-2 w-full">
                    <Server size={24} />
                    <span className="font-semibold">OpenWrt mini PC · LibreFi</span>
                    <span className="text-xs text-foreground/60 text-center">Routing · Multi-ISP · Firewall · DHCP · Captive portal</span>
                </div>
                <div className="flex justify-center"><span className="text-foreground/40">↓</span></div>
                <div className="rounded-lg border border-border p-4 w-full flex flex-col items-center gap-2">
                    <Network size={24} />
                    <span className="font-semibold">TP-Link TL-SG108E</span>
                    <span className="text-xs text-foreground/60">8-port managed switch · Port 1 is the VLAN trunk</span>
                    <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 w-full mt-2">
                        {switchPorts.map(item => {
                            const name = item.port >= 5 && item.port <= 7 ? portApNames[item.port - 5] : item.port === 4 ? portVendoName : item.name;
                            const registeredAp = item.port >= 5 && item.port <= 7 ? enabledAps[item.port - 5] : undefined;
                            const reachable = registeredAp ? apReachability[registeredAp.ip] : undefined;
                            return (
                                <div key={item.port} className="rounded-lg border border-border bg-background p-3 min-w-0 flex flex-col gap-2">
                                    <div className="flex items-center justify-between">
                                        <span className="text-xs font-semibold text-foreground/60">PORT {item.port}</span>
                                        <PortIcon kind={item.kind} />
                                    </div>
                                    <span className="text-sm font-medium break-words">{name}</span>
                                    <span className="text-xs text-foreground/60">{item.detail}</span>
                                    <span className="text-[11px] leading-snug text-foreground/50">{item.vlans}</span>
                                    {registeredAp && (
                                        <span className={reachable === undefined ? "text-[11px] text-foreground/50" : reachable ? "text-[11px] text-emerald-600" : "text-[11px] text-amber-600"}>
                                            {reachable === undefined ? "Registered" : reachable ? "Responding" : "Not responding"}
                                        </span>
                                    )}
                                    {item.port === 4 && enabledVendos.length > 0 && (
                                        <span className="text-[11px] text-foreground/50">{enabledVendos.filter(v => v.online).length} online via vendo connection</span>
                                    )}
                                </div>
                            );
                        })}
                    </div>
                </div>
                <p className="text-xs text-foreground/50">
                    This diagram shows the configured port plan, not a live readout from the switch. LibreFi does not detect whether a physical cable is plugged into a particular switch port or verify the switch's VLAN table.
                </p>
            </section>

            <section className="rounded-xl border border-border p-5 flex flex-col gap-4">
                <div className="flex flex-wrap items-center justify-between gap-3">
                    <div>
                        <h2 className="text-lg font-semibold">VLAN reference</h2>
                        <p className="text-sm text-foreground/60">The VLAN IDs agreed for this installation.</p>
                    </div>
                    <Button variant="outline" size="sm" onClick={() => void loadDevices()} disabled={loading}>
                        {loading ? <Loader2 className="mr-2 animate-spin" size={15} /> : <RefreshCw className="mr-2" size={15} />}
                        Refresh
                    </Button>
                </div>
                <div className="grid gap-2 sm:grid-cols-2">
                    {vlanInfo.map(vlan => (
                        <div key={vlan.id} className="rounded-lg border border-border p-3 flex items-center justify-between gap-3">
                            <div>
                                <p className="font-medium">{vlan.name}</p>
                                <p className="text-xs text-foreground/60">{vlan.purpose}</p>
                            </div>
                            <span className="font-mono text-lg font-semibold">{vlan.id}</span>
                        </div>
                    ))}
                </div>
            </section>

            <section className="rounded-xl border border-border p-5 flex flex-col gap-3">
                <div className="flex flex-wrap items-center justify-between gap-3">
                    <div>
                        <h2 className="text-lg font-semibold">Access point status</h2>
                        <p className="text-sm text-foreground/60">Registered AP inventory. A reachability check scans the configured customer LAN only.</p>
                    </div>
                    <Button variant="outline" size="sm" onClick={() => void checkAccessPoints()} disabled={checking || loading}>
                        {checking ? <Loader2 className="mr-2 animate-spin" size={15} /> : <Activity className="mr-2" size={15} />}
                        {checking ? "Checking..." : "Check AP status"}
                    </Button>
                </div>
                {enabledAps.length === 0 ? (
                    <p className="text-sm text-foreground/60 rounded-lg bg-muted/40 p-4 text-center">No enabled access points are registered.</p>
                ) : enabledAps.map(ap => (
                    <div key={ap.ap_id} className="rounded-lg border border-border p-3 flex items-center justify-between gap-3">
                        <div className="min-w-0">
                            <p className="font-medium">{ap.name}</p>
                            <p className="font-mono text-xs text-foreground/60">{ap.ip}</p>
                            {ap.location && <p className="text-xs text-foreground/50">{ap.location}</p>}
                        </div>
                        <span className={apReachability[ap.ip] === undefined ? "text-xs text-foreground/50" : apReachability[ap.ip] ? "text-xs text-emerald-600" : "text-xs text-amber-600"}>
                            {apReachability[ap.ip] === undefined ? "Not checked" : apReachability[ap.ip] ? "Responding" : "Not responding"}
                        </span>
                    </div>
                ))}
                {lastChecked && <p className="text-xs text-foreground/50">Last checked: {new Date(lastChecked).toLocaleTimeString()}</p>}
                <p className="text-xs text-foreground/50">Reachability only confirms that an IP responds to a ping or common management-port check. It does not confirm AP model, Wi-Fi configuration, or switch-port assignment.</p>
            </section>
        </div>
    );
}
