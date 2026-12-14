import { useCallback, useEffect, useState } from "react";
import { Button } from "../ui/button";
import { Input } from "../ui/input";
import { Label } from "../ui/label";
import { Loader2, RefreshCw, Save } from "lucide-react";

type LocalInterface = {
    name: string;
    link: string;
    speed_mbps: number | null;
    label: string | null;
};
type Neighbor = {
    local_interface: string;
    local_label: string | null;
    neighbor_name: string | null;
    neighbor_description: string | null;
    remote_port: string | null;
    remote_port_description: string | null;
};
type Snapshot = {
    interfaces: LocalInterface[];
    neighbors: Neighbor[];
    capabilities: Record<string, string>;
    notes: string[];
};

export default function SwitchMonitoring() {
    const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
    const [labels, setLabels] = useState<Record<string, string>>({});
    const [loading, setLoading] = useState(false);
    const [saving, setSaving] = useState("");
    const [error, setError] = useState("");

    const payload = useCallback((value: unknown) => btoa(JSON.stringify(value)), []);

    const refresh = useCallback(async () => {
        setLoading(true);
        setError("");
        try {
            const response = await fetch(`/api/admin/switch/local?payload=${encodeURIComponent(payload({ action: "get" }))}`);
            const data = await response.json();
            if (!response.ok || !data.ok) throw new Error(data.error || `Discovery failed (HTTP ${response.status})`);
            setSnapshot(data);
            setLabels(Object.fromEntries((data.interfaces || []).map((item: LocalInterface) => [item.name, item.label || ""])));
        } catch (err) {
            setError(err instanceof Error ? err.message : "Could not read local network interfaces.");
            setSnapshot(null);
        } finally {
            setLoading(false);
        }
    }, [payload]);

    useEffect(() => { void refresh(); }, [refresh]);

    async function saveLabel(iface: string) {
        setSaving(iface);
        setError("");
        try {
            const response = await fetch("/api/admin/switch/label", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ interface: iface, label: labels[iface] || null }),
            });
            const data = await response.json();
            if (!response.ok || !data.ok) throw new Error(data.error || "Could not save interface label.");
            await refresh();
        } catch (err) {
            setError(err instanceof Error ? err.message : "Could not save interface label.");
        } finally {
            setSaving("");
        }
    }

    return (
        <section className="rounded-xl border border-border p-5 flex flex-col gap-4">
            <div className="flex items-start justify-between gap-3">
                <div>
                    <h2 className="text-lg font-semibold">Local Switch Link Discovery</h2>
                    <p className="text-sm text-foreground/60">Read-only discovery uses optional LLDP neighbor data and the LibreFi host's physical network interfaces. It does not scan clients or downstream devices.</p>
                </div>
                <Button type="button" variant="outline" onClick={() => void refresh()} disabled={loading}>
                    {loading ? <Loader2 className="mr-2 animate-spin" size={15} /> : <RefreshCw className="mr-2" size={15} />}
                    Refresh
                </Button>
            </div>
            {error && <p role="alert" className="rounded-md bg-destructive/10 p-3 text-sm text-destructive">{error}</p>}
            {snapshot && <>
                <div className="grid gap-2 sm:grid-cols-2">
                    {Object.entries(snapshot.capabilities).map(([name, status]) => (
                        <div key={name} className="rounded-md bg-muted p-2 text-xs">
                            <span className="font-medium">{name.replaceAll("_", " ")}</span>
                            <span className="text-foreground/60"> · {status}</span>
                        </div>
                    ))}
                </div>
                <div>
                    <h3 className="font-medium mb-2">LibreFi physical interfaces</h3>
                    {snapshot.interfaces.length === 0 ? <p className="text-sm text-foreground/60">No physical host interfaces were detected.</p> : (
                        <div className="overflow-x-auto rounded-md border border-border">
                            <table className="w-full min-w-[560px] text-sm">
                                <thead className="bg-muted text-left"><tr>
                                    <th className="p-3">Host interface</th><th className="p-3">Link</th><th className="p-3">Host NIC speed</th><th className="p-3">Manual label</th><th className="p-3">Action</th>
                                </tr></thead>
                                <tbody>{snapshot.interfaces.map((iface) => (
                                    <tr key={iface.name} className="border-t border-border">
                                        <td className="p-3 font-mono">{iface.name}</td>
                                        <td className="p-3">{iface.link}</td>
                                        <td className="p-3">{iface.speed_mbps ? `${iface.speed_mbps} Mbps` : "Unavailable"}</td>
                                        <td className="p-3">
                                            <Label htmlFor={`switch-label-${iface.name}`} className="sr-only">Label for {iface.name}</Label>
                                            <Input id={`switch-label-${iface.name}`} value={labels[iface.name] || ""} maxLength={80} placeholder="e.g. Uplink to switch" onChange={(event) => setLabels(current => ({ ...current, [iface.name]: event.target.value }))} />
                                        </td>
                                        <td className="p-3">
                                            <Button size="sm" variant="outline" disabled={saving === iface.name} onClick={() => void saveLabel(iface.name)}>
                                                {saving === iface.name ? <Loader2 className="mr-1 animate-spin" size={14} /> : <Save className="mr-1" size={14} />} Save
                                            </Button>
                                        </td>
                                    </tr>
                                ))}</tbody>
                            </table>
                        </div>
                    )}
                </div>
                <div>
                    <h3 className="font-medium mb-2">LLDP adjacent neighbors</h3>
                    {snapshot.neighbors.length === 0 ? <p className="text-sm text-foreground/60">No LLDP neighbor was reported. Install and configure a lightweight LLDP agent on the LibreFi host, and enable LLDP on the directly connected switch, if supported.</p> : (
                        <div className="flex flex-col gap-2">
                            {snapshot.neighbors.map((neighbor, index) => (
                                <article key={`${neighbor.local_interface}-${index}`} className="rounded-md border border-border p-3 text-sm">
                                    <p><span className="font-medium">Local:</span> {neighbor.local_label || neighbor.local_interface}</p>
                                    <p><span className="font-medium">Neighbor:</span> {neighbor.neighbor_name || neighbor.neighbor_description || "Name unavailable"}</p>
                                    <p><span className="font-medium">Remote port:</span> {neighbor.remote_port || neighbor.remote_port_description || "Unavailable"}</p>
                                </article>
                            ))}
                        </div>
                    )}
                </div>
                {snapshot.notes.map((note, index) => <p key={index} className="text-xs text-foreground/50">{note}</p>)}
            </>}
        </section>
    );
}
