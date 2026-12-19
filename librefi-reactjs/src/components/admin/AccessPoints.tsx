import { useCallback, useEffect, useState } from "react";
import { Button } from "../ui/button";
import { Input } from "../ui/input";
import { Label } from "../ui/label";
import { toast } from "../ui/toast";
import { Loader2, Pencil, Plus, Radar, RefreshCw, Trash2, X } from "lucide-react";

type AccessPoint = {
    ap_id: string;
    name: string;
    ip: string;
    location: string;
    created_at: number;
};

type DiscoveredDevice = {
    ip: string;
    mac: string | null;
    online: boolean;
    web_management_ports: number[];
    ssh_available: boolean;
};

const emptyForm = { name: "", ip: "", location: "" };

export default function AdminAccessPoints() {
    const [accessPoints, setAccessPoints] = useState<AccessPoint[]>([]);
    const [form, setForm] = useState(emptyForm);
    const [editingId, setEditingId] = useState("");
    const [loading, setLoading] = useState(true);
    const [saving, setSaving] = useState(false);
    const [busyId, setBusyId] = useState("");
    const [scanning, setScanning] = useState(false);
    const [checkingStatuses, setCheckingStatuses] = useState(false);
    const [apStatuses, setApStatuses] = useState<Record<string, boolean>>({});
    const [statusCheckedAt, setStatusCheckedAt] = useState("");
    const [discovered, setDiscovered] = useState<DiscoveredDevice[]>([]);
    const [scanNote, setScanNote] = useState("");

    const adminPayload = useCallback((value: unknown) => JSON.stringify(value), []);

    const loadAccessPoints = useCallback(async () => {
        setLoading(true);
        try {
            const payload = btoa(adminPayload({ action: "get" }));
            const response = await fetch(`/api/admin/access-points?payload=${encodeURIComponent(payload)}`);
            const data = await response.json();
            if (!response.ok || !data.ok) throw new Error(data.error || `Request failed (HTTP ${response.status})`);
            setAccessPoints(data.access_points || []);
        } catch (error) {
            toast.error("Could not load access points", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Network error.",
            });
        } finally {
            setLoading(false);
        }
    }, [adminPayload]);

    useEffect(() => {
        void loadAccessPoints();
    }, [loadAccessPoints]);

    async function scanLan() {
        setScanning(true);
        setDiscovered([]);
        setScanNote("");
        try {
            const response = await fetch("/api/admin/access-points/scan", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: adminPayload({}),
            });
            const data = await response.json();
            if (!response.ok || !data.ok) throw new Error(data.error || `Scan failed (HTTP ${response.status})`);
            setDiscovered(data.devices || []);
            setScanNote(data.note || "");
            toast.success(`LAN scan complete: ${(data.devices || []).length} reachable device(s)`, { position: "top-center" });
        } catch (error) {
            toast.error("Could not scan the LAN", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Network error.",
            });
        } finally {
            setScanning(false);
        }
    }

    function prepareDiscoveredDevice(device: DiscoveredDevice) {
        setEditingId("");
        setForm({
            name: `Access point ${device.ip}`,
            ip: device.ip,
            location: "",
        });
        window.scrollTo({ top: 0, behavior: "smooth" });
    }

    function resetForm() {
        setForm(emptyForm);
        setEditingId("");
    }

    async function saveAccessPoint() {
        setSaving(true);
        try {
            const response = await fetch("/api/admin/access-points", {
                method: editingId ? "PUT" : "POST",
                headers: { "Content-Type": "application/json" },
                body: adminPayload(editingId ? { ...form, ap_id: editingId } : form),
            });
            const data = await response.json();
            if (!response.ok || !data.ok) throw new Error(data.error || `Save failed (HTTP ${response.status})`);
            toast.success(editingId ? "Access point updated" : "Access point registered", { position: "top-center" });
            resetForm();
            await loadAccessPoints();
        } catch (error) {
            toast.error("Could not save access point", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Network error.",
            });
        } finally {
            setSaving(false);
        }
    }

    function editAccessPoint(accessPoint: AccessPoint) {
        setEditingId(accessPoint.ap_id);
        setForm({
            name: accessPoint.name,
            ip: accessPoint.ip,
            location: accessPoint.location,
        });
    }


    async function refreshStatuses() {
        setCheckingStatuses(true);
        try {
            const response = await fetch("/api/admin/access-points/check", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: adminPayload({}),
            });
            const data = await response.json();
            if (!response.ok || !data.ok) throw new Error(data.error || `Status check failed (HTTP ${response.status})`);
            const nextStatuses: Record<string, boolean> = {};
            for (const result of data.statuses || []) nextStatuses[result.ap_id] = Boolean(result.online);
            setApStatuses(nextStatuses);
            setStatusCheckedAt(new Date().toLocaleTimeString());
            toast.success("Access point statuses refreshed", { position: "top-center" });
        } catch (error) {
            toast.error("Could not refresh access point statuses", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Network error.",
            });
        } finally {
            setCheckingStatuses(false);
        }
    }

    async function deleteAccessPoint(accessPoint: AccessPoint) {
        if (!window.confirm(`Permanently remove "${accessPoint.name}" from the registered AP list?`)) return;
        setBusyId(accessPoint.ap_id);
        try {
            const response = await fetch("/api/admin/access-points", {
                method: "DELETE",
                headers: { "Content-Type": "application/json" },
                body: adminPayload({ ap_id: accessPoint.ap_id }),
            });
            const data = await response.json();
            if (!response.ok || !data.ok) throw new Error(data.error || `Delete failed (HTTP ${response.status})`);
            if (editingId === accessPoint.ap_id) resetForm();
            toast.success("Access point removed", { position: "top-center" });
            await loadAccessPoints();
        } catch (error) {
            toast.error("Could not remove access point", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Network error.",
            });
        } finally {
            setBusyId("");
        }
    }

    return (
        <div className="mx-auto flex max-w-5xl flex-col gap-5 p-4 pt-0 pb-24">
            <section className="rounded-xl border border-border p-5 flex flex-col gap-4">
                <div>
                    <h2 className="text-lg font-semibold">{editingId ? "Edit registered access point" : "Register an external access point"}</h2>
                    <p className="text-sm text-foreground/60">
                        Register Ethernet-connected APs on the LibreFi LAN. Registration stores the device in the inventory; it does not change the AP settings.
                    </p>
                </div>
                <div className="grid gap-3 sm:grid-cols-2">
                    <div className="space-y-1.5">
                        <Label>AP name</Label>
                        <Input value={form.name} maxLength={64} placeholder="e.g. Hallway AP" onChange={event => setForm({ ...form, name: event.target.value })} />
                    </div>
                    <div className="space-y-1.5">
                        <Label>IPv4 address</Label>
                        <Input value={form.ip} placeholder="10.0.0.2" onChange={event => setForm({ ...form, ip: event.target.value })} />
                    </div>
                    <div className="space-y-1.5">
                        <Label>Location (optional)</Label>
                        <Input value={form.location} maxLength={128} placeholder="e.g. Second floor" onChange={event => setForm({ ...form, location: event.target.value })} />
                    </div>
                </div>
                <div className="flex flex-wrap justify-end gap-2">
                    {editingId && <Button variant="outline" onClick={resetForm}><X className="mr-2" size={15} />Cancel edit</Button>}
                    <Button disabled={saving || !form.name.trim() || !form.ip.trim()} onClick={saveAccessPoint}>
                        {saving ? <Loader2 className="mr-2 animate-spin" size={15} /> : editingId ? null : <Plus className="mr-2" size={15} />}
                        {editingId ? "Save changes" : "Register AP"}
                    </Button>
                </div>
            </section>

            <section className="rounded-xl border border-border p-5 flex flex-col gap-4">
                <div className="flex flex-wrap items-center justify-between gap-3">
                    <div>
                        <h2 className="text-lg font-semibold">Discover devices on the LibreFi LAN</h2>
                        <p className="text-sm text-foreground/60">
                            Scan the configured LAN subnet for responding devices. Discovery does not register devices or change their settings.
                        </p>
                    </div>
                    <Button variant="outline" onClick={() => void scanLan()} disabled={scanning}>
                        {scanning ? <Loader2 className="mr-2 animate-spin" size={15} /> : <Radar className="mr-2" size={15} />}
                        {scanning ? "Scanning LAN..." : "Scan LAN"}
                    </Button>
                </div>
                {discovered.length > 0 ? (
                    <div className="flex flex-col gap-3">
                        {discovered.map(device => (
                            <article key={device.ip} className="rounded-lg border border-border p-4 flex flex-col gap-2">
                                <div className="flex flex-wrap items-center justify-between gap-2">
                                    <div>
                                        <p className="font-mono font-semibold">{device.ip}</p>
                                        <p className="text-xs text-foreground/60">
                                            {device.mac ? `MAC: ${device.mac}` : "MAC address not available"}
                                        </p>
                                    </div>
                                    <span className="rounded-full bg-emerald-500/10 px-2 py-1 text-xs text-emerald-600">Responding</span>
                                </div>
                                <p className="text-xs text-foreground/70">
                                    {device.web_management_ports.length
                                        ? `Web interface port(s): ${device.web_management_ports.join(", ")}`
                                        : "No common web-management port detected"}
                                    {device.ssh_available ? " · SSH port detected" : ""}
                                </p>
                                <p className="text-xs text-foreground/50">
                                    Device type, manufacturer, model, Wi-Fi bands, channels, and remote configuration support are not confirmed by this scan.
                                </p>
                                <div>
                                    <Button size="sm" variant="outline" onClick={() => prepareDiscoveredDevice(device)}>
                                        Use this device for registration
                                    </Button>
                                </div>
                            </article>
                        ))}
                    </div>
                ) : (
                    <p className="rounded-lg bg-foreground/5 p-4 text-center text-sm text-foreground/60">
                        {scanning ? "Checking devices in the configured LAN subnet..." : "No scan results yet. Run a scan to find reachable devices."}
                    </p>
                )}
                {scanNote && <p className="text-xs text-foreground/50">{scanNote}</p>}
            </section>

            <section className="rounded-xl border border-border p-5 flex flex-col gap-4">
                <div className="flex items-center justify-between gap-3">
                    <div>
                        <h2 className="text-lg font-semibold">Registered access points</h2>
                        <p className="text-sm text-foreground/60">AP records are stored persistently. Refresh status checks each registered AP's network reachability; no background checks run.</p>
                    </div>
                    <Button variant="outline" onClick={() => void refreshStatuses()} disabled={loading || checkingStatuses || accessPoints.length === 0}>
                        {checkingStatuses ? <Loader2 className="mr-2 animate-spin" size={15} /> : <RefreshCw className="mr-2" size={15} />}
                        {checkingStatuses ? "Checking..." : "Refresh status"}
                    </Button>
                </div>

                {loading ? (
                    <div className="flex justify-center p-8"><Loader2 className="animate-spin" /></div>
                ) : accessPoints.length === 0 ? (
                    <p className="rounded-lg bg-foreground/5 p-5 text-center text-sm text-foreground/60">No external access points registered yet.</p>
                ) : (
                    <div className="flex flex-col gap-3">
                        {accessPoints.map(accessPoint => (
                            <article key={accessPoint.ap_id} className="rounded-lg border border-border p-4 flex flex-col gap-3">
                                <div className="flex flex-wrap items-start justify-between gap-2">
                                    <div className="min-w-0">
                                        <h3 className="font-semibold break-words">{accessPoint.name}</h3>
                                        <p className="font-mono text-sm text-foreground/70">{accessPoint.ip}</p>
                                        {accessPoint.location && <p className="text-xs text-foreground/50">{accessPoint.location}</p>}
                                    </div>
                                    <span className={apStatuses[accessPoint.ap_id] === undefined ? "rounded-full bg-foreground/5 px-2 py-1 text-xs text-foreground/60" : apStatuses[accessPoint.ap_id] ? "rounded-full bg-emerald-500/10 px-2 py-1 text-xs text-emerald-600" : "rounded-full bg-red-500/10 px-2 py-1 text-xs text-red-600"}>
                                        {apStatuses[accessPoint.ap_id] === undefined ? "Not checked" : apStatuses[accessPoint.ap_id] ? "Online" : "Offline"}
                                    </span>
                                </div>
                                <div className="flex flex-wrap gap-2 border-t border-border pt-3">
                                    <Button size="sm" variant="outline" disabled={busyId === accessPoint.ap_id} onClick={() => editAccessPoint(accessPoint)}>
                                        <Pencil className="mr-1" size={14} />Edit
                                    </Button>
                                    <Button size="sm" variant="destructive" disabled={busyId === accessPoint.ap_id} onClick={() => void deleteAccessPoint(accessPoint)}>
                                        {busyId === accessPoint.ap_id ? <Loader2 className="mr-1 animate-spin" size={14} /> : <Trash2 className="mr-1" size={14} />}
                                        Remove
                                    </Button>
                                </div>
                            </article>
                        ))}
                    </div>
                )}
                {statusCheckedAt && <p className="text-xs text-foreground/50">Last checked: {statusCheckedAt}</p>}
            </section>
        </div>
    );
}
