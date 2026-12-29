import { useCallback, useEffect, useState } from "react";

import { Button } from "../ui/button";
import { Input } from "../ui/input";
import { Label } from "../ui/label";
import { toast } from "../ui/toast";
import { Copy, Loader2, Pencil, Plus, RefreshCw, RotateCw, ShieldOff, Trash2 } from "lucide-react";

type Vendo = {
    vendo_id: string;
    name: string;
    enabled: boolean;
    online: boolean;
    credential_active: boolean;
    coin_value_per_pulse: number;
    pulse_debounce_ms: number;
    pulse_batch_delay_ms: number;
    physical_mac: string | null;
    static_ip: string | null;
    created_at: number;
};

type CredentialNotice = {
    vendoName: string;
    vendoId: string;
    credential: string;
};

export default function AdminVendos() {
    const [vendos, setVendos] = useState<Vendo[]>([]);
    const [name, setName] = useState("");
    const [loading, setLoading] = useState(true);
    const [saving, setSaving] = useState(false);
    const [busyId, setBusyId] = useState("");
    const [credentialNotice, setCredentialNotice] = useState<CredentialNotice | null>(null);
    const [suggestedIp, setSuggestedIp] = useState<string | null>(null);
    const [vendoVlanStatus, setVendoVlanStatus] = useState<{
        configured: boolean;
        interface_up: boolean;
        gateway: string | null;
        gateway_present: boolean;
        vlan_id: number;
        dhcp_configured: boolean;
        dhcp_range_start: string | null;
        dhcp_range_end: string | null;
        dhcp_start: number | null;
        dhcp_limit: number | null;
        dhcp_leases_available: boolean;
        active_dhcp_lease_count: number | null;
    } | null>(null);

    const adminPayload = useCallback((value: unknown) => JSON.stringify(value), []);

    const loadVendos = useCallback(async () => {
        setLoading(true);
        try {
            const payload = adminPayload({ action: "get" });
            const response = await fetch(
                `/api/admin/vendos?payload=${encodeURIComponent(btoa(payload))}`
            );
            const data = await response.json();
            if (!response.ok || !data.ok) {
                throw new Error(data.error || `Request failed (HTTP ${response.status})`);
            }
            setVendos(data.vendos || []);
            setSuggestedIp(data.suggested_static_ip || null);
            const vlanResponse = await fetch(`/api/admin/vendos/network-status?payload=${encodeURIComponent(btoa(adminPayload({ action: "get" })))}`);
            if (vlanResponse.ok) {
                const vlanData = await vlanResponse.json();
                setVendoVlanStatus({
                    configured: vlanData.configured === true,
                    interface_up: vlanData.interface_up === true,
                    gateway: typeof vlanData.gateway === "string" ? vlanData.gateway : null,
                    gateway_present: vlanData.gateway_present === true,
                    vlan_id: Number(vlanData.vlan_id || 40),
                    dhcp_configured: vlanData.dhcp_configured === true,
                    dhcp_range_start: typeof vlanData.dhcp_range_start === "string" ? vlanData.dhcp_range_start : null,
                    dhcp_range_end: typeof vlanData.dhcp_range_end === "string" ? vlanData.dhcp_range_end : null,
                    dhcp_start: Number.isFinite(Number(vlanData.dhcp_start)) ? Number(vlanData.dhcp_start) : null,
                    dhcp_limit: Number.isFinite(Number(vlanData.dhcp_limit)) ? Number(vlanData.dhcp_limit) : null,
                    dhcp_leases_available: vlanData.dhcp_leases_available === true,
                    active_dhcp_lease_count: Number.isFinite(Number(vlanData.active_dhcp_lease_count)) ? Number(vlanData.active_dhcp_lease_count) : null,
                });
            }
        } catch (error) {
            toast.error("Could not load vendos", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Network error.",
            });
        } finally {
            setLoading(false);
        }
    }, [adminPayload]);

    useEffect(() => {
        void loadVendos();
    }, [loadVendos]);

    async function configureVendoNetwork(vendo: Vendo) {
        const macText = window.prompt(
            `Physical network MAC address of "${vendo.name}" (not a customer reservation MAC):`,
            vendo.physical_mac || ""
        );
        if (macText === null) return;
        const trimmedMac = macText.trim();
        let ipText = "";
        if (trimmedMac) {
            const suggested = suggestedIp || "";
            ipText = window.prompt(
                `Static IP for the physical Vendo controller. Suggested next available address: ${suggested || "none available"}`,
                vendo.static_ip || suggested
            ) ?? "";
            if (!ipText && !window.confirm("No IP was entered. Cancel this assignment?")) return;
        }
        setBusyId(vendo.vendo_id);
        try {
            const response = await fetch("/api/admin/vendos/network-identity", {
                method: "PUT",
                headers: { "Content-Type": "application/json" },
                body: adminPayload({
                    vendo_id: vendo.vendo_id,
                    physical_mac: trimmedMac || null,
                    static_ip: trimmedMac ? ipText.trim() || null : null,
                }),
            });
            const data = await response.json();
            if (!response.ok || !data.ok) throw new Error(data.error || "Could not save Vendo network identity.");
            toast.success("Vendo network identity saved", {
                position: "top-center",
                description: "Use this MAC/IP information when configuring the DHCP reservation manually in OpenWrt.",
            });
            await loadVendos();
        } catch (error) {
            toast.error("Could not save Vendo network identity", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Network error.",
            });
        } finally {
            setBusyId("");
        }
    }

    async function createVendo() {
        const trimmedName = name.trim();
        if (!trimmedName) return;
        setSaving(true);
        try {
            const response = await fetch("/api/admin/vendos", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: adminPayload({ name: trimmedName }),
            });
            const data = await response.json();
            if (!response.ok || !data.ok || !data.credential) {
                throw new Error(data.error || `Registration failed (HTTP ${response.status})`);
            }
            setCredentialNotice({
                vendoName: data.vendo.name,
                vendoId: data.vendo.vendo_id,
                credential: data.credential,
            });
            setName("");
            toast.success("Vendo registered", {
                position: "top-center",
                description: "Save its credential now. It will only be shown once.",
            });
            await loadVendos();
        } catch (error) {
            toast.error("Could not register vendo", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Network error.",
            });
        } finally {
            setSaving(false);
        }
    }

    async function updateVendo(vendo: Vendo, action: "enable" | "disable" | "rotate" | "revoke" | "delete") {
        if (action === "revoke" && !window.confirm(`Revoke the credential for "${vendo.name}"? The device will no longer authenticate.`)) return;
        if (action === "rotate" && !window.confirm(`Rotate the credential for "${vendo.name}"? Its old credential will stop working.`)) return;
        if (action === "delete" && !window.confirm(`Permanently delete "${vendo.name}"? Its registration, credential, and active reservation will be removed. Payment history will be retained.`)) return;

        setBusyId(vendo.vendo_id);
        try {
            const method = action === "enable" || action === "disable" ? "PUT" : action === "delete" ? "DELETE" : "POST";
            const endpoint = action === "rotate"
                ? "/api/admin/vendos/rotate"
                : action === "revoke"
                    ? "/api/admin/vendos/revoke"
                    : "/api/admin/vendos";
            const payload = action === "enable" || action === "disable"
                ? { vendo_id: vendo.vendo_id, enabled: action === "enable" }
                : { vendo_id: vendo.vendo_id };
            const response = await fetch(endpoint, {
                method,
                headers: { "Content-Type": "application/json" },
                body: adminPayload(payload),
            });
            const data = await response.json();
            if (!response.ok || !data.ok) {
                throw new Error(data.error || `Request failed (HTTP ${response.status})`);
            }

            if (action === "rotate") {
                setCredentialNotice({
                    vendoName: vendo.name,
                    vendoId: vendo.vendo_id,
                    credential: data.credential,
                });
                toast.success("Credential rotated", {
                    position: "top-center",
                    description: "Save the new credential now. The previous one is invalid.",
                });
            } else if (action === "delete") {
                setCredentialNotice((current) => current?.vendoName === vendo.name ? null : current);
                toast.success("Vendo deleted", { position: "top-center" });
            } else if (action === "revoke") {
                setCredentialNotice(null);
                toast.success("Credential revoked", { position: "top-center" });
            } else {
                toast.success(action === "enable" ? "Vendo enabled" : "Vendo disabled", {
                    position: "top-center",
                });
            }
            await loadVendos();
        } catch (error) {
            toast.error("Vendo update failed", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Network error.",
            });
        } finally {
            setBusyId("");
        }
    }

    async function updatePulseSettings(vendo: Vendo) {
        const coinValueText = window.prompt(
            `Whole-peso value represented by each pulse on "${vendo.name}" (1–1000):`,
            String(vendo.coin_value_per_pulse)
        );
        if (coinValueText === null) return;
        const debounceText = window.prompt(
            "Pulse debounce in milliseconds (10–500):",
            String(vendo.pulse_debounce_ms)
        );
        if (debounceText === null) return;
        const batchText = window.prompt(
            "Pulse batching delay in milliseconds (50–1000):",
            String(vendo.pulse_batch_delay_ms)
        );
        if (batchText === null) return;

        const coinValue = Number(coinValueText);
        const debounce = Number(debounceText);
        const batchDelay = Number(batchText);
        if (!Number.isInteger(coinValue) || coinValue < 1 || coinValue > 1000 ||
            !Number.isInteger(debounce) || debounce < 10 || debounce > 500 ||
            !Number.isInteger(batchDelay) || batchDelay < 50 || batchDelay > 1000) {
            toast.error("Invalid pulse settings", {
                position: "top-center",
                description: "Use whole numbers within the displayed ranges.",
            });
            return;
        }

        setBusyId(vendo.vendo_id);
        try {
            const response = await fetch("/api/admin/vendos/coin-settings", {
                method: "PUT",
                headers: { "Content-Type": "application/json" },
                body: adminPayload({
                    vendo_id: vendo.vendo_id,
                    coin_value_per_pulse: coinValue,
                    pulse_debounce_ms: debounce,
                    pulse_batch_delay_ms: batchDelay,
                }),
            });
            const data = await response.json();
            if (!response.ok || !data.ok) {
                throw new Error(data.error || `Request failed (HTTP ${response.status})`);
            }
            toast.success("Pulse settings updated", {
                position: "top-center",
                description: `₱${coinValue} per pulse, ${debounce} ms debounce, and ${batchDelay} ms batching delay will apply to the next customer reservation.`,
            });
            await loadVendos();
        } catch (error) {
            toast.error("Could not update pulse settings", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Network error.",
            });
        } finally {
            setBusyId("");
        }
    }

    async function renameVendo(vendo: Vendo) {
        const nextName = window.prompt("Enter a new name for this vendo:", vendo.name);
        if (nextName === null || nextName.trim() === vendo.name) return;

        setBusyId(vendo.vendo_id);
        try {
            const response = await fetch("/api/admin/vendos/rename", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: adminPayload({ vendo_id: vendo.vendo_id, name: nextName }),
            });
            const data = await response.json();
            if (!response.ok || !data.ok) {
                throw new Error(data.error || `Rename failed (HTTP ${response.status})`);
            }

            toast.success("Vendo renamed", {
                position: "top-center",
                description: `Name updated to "${data.vendo.name}".`,
            });
            await loadVendos();
        } catch (error) {
            toast.error("Could not rename vendo", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Network error.",
            });
        } finally {
            setBusyId("");
        }
    }

    async function copyText(value: string, label: string) {
        try {
            await navigator.clipboard.writeText(value);
            toast.success(`${label} copied`, { position: "top-center" });
        } catch {
            toast.error("Clipboard unavailable", {
                position: "top-center",
                description: `Select the ${label.toLowerCase()} and copy it manually.`,
            });
        }
    }

    return (
        <div className="mx-auto flex max-w-5xl flex-col gap-5 p-4 pt-0 pb-24">
            <section className="rounded-xl border border-border p-5 flex flex-col gap-4">
                <div className="flex items-start justify-between gap-4">
                    <div>
                        <h2 className="text-lg font-semibold">Vendo Network — OpenWrt Status</h2>
                        <p className="text-sm text-foreground/60">
                            Live values read from OpenWrt. To change them, use LuCI, then refresh here.
                        </p>
                    </div>
                    <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        onClick={() => void loadVendos()}
                        disabled={loading}
                        className="shrink-0"
                    >
                        {loading ? <Loader2 className="mr-2 animate-spin" size={15} /> : <RefreshCw className="mr-2" size={15} />}
                        Refresh
                    </Button>
                </div>
                <div className="grid gap-3 sm:grid-cols-2">
                    <div className="rounded-md bg-muted p-3">
                        <p className="text-xs text-foreground/60">Interface status</p>
                        <p className="font-medium">{vendoVlanStatus?.interface_up && vendoVlanStatus?.gateway_present && vendoVlanStatus?.dhcp_configured
                            ? "Online · gateway and DHCP verified"
                            : vendoVlanStatus?.configured
                                ? "Configured, but interface, gateway, or DHCP scope is unavailable"
                                : "Not detected"}</p>
                        <p className="mt-1 text-xs text-foreground/50">Check in LuCI: Network → Interfaces → vendo.</p>
                    </div>
                    <div className="rounded-md bg-muted p-3">
                        <p className="text-xs text-foreground/60">VLAN ID</p>
                        <p className="font-medium">{vendoVlanStatus?.configured ? vendoVlanStatus.vlan_id : "Not detected"}</p>
                        <p className="mt-1 text-xs text-foreground/50">Check in LuCI: Network → Interfaces → vendo → Device.</p>
                    </div>
                    <div className="rounded-md bg-muted p-3">
                        <p className="text-xs text-foreground/60">Gateway</p>
                        <p className="font-medium">{vendoVlanStatus?.gateway_present ? `${vendoVlanStatus.gateway}/24` : "Not detected"}</p>
                        <p className="mt-1 text-xs text-foreground/50">Edit in LuCI: Network → Interfaces → vendo → General Settings.</p>
                    </div>
                    <div className="rounded-md bg-muted p-3">
                        <p className="text-xs text-foreground/60">DHCP address range</p>
                        <p className="font-medium">{vendoVlanStatus?.dhcp_configured && vendoVlanStatus.dhcp_range_start && vendoVlanStatus.dhcp_range_end
                            ? `${vendoVlanStatus.dhcp_range_start} – ${vendoVlanStatus.dhcp_range_end}`
                            : "Not detected"}</p>
                        <p className="mt-1 text-xs text-foreground/50">Edit in LuCI: Network → Interfaces → vendo → DHCP Server → General Setup.</p>
                    </div>
                </div>
                <p className="text-xs text-foreground/50">
                    DHCP lease verification: {vendoVlanStatus?.dhcp_leases_available
                        ? `${vendoVlanStatus.active_dhcp_lease_count ?? 0} active lease(s) checked in the Vendo DHCP range.`
                        : "Unavailable — IP suggestions and assignments are blocked until OpenWrt DHCP leases can be read."}
                </p>
                <p className="text-xs text-foreground/50">
                    Next available Vendo IP suggestion: {suggestedIp || (vendoVlanStatus?.dhcp_configured && vendoVlanStatus?.dhcp_leases_available
                        ? "No free address in the detected DHCP range"
                        : "Not verified")}
                </p>
            </section>

            <section className="rounded-xl border border-border p-5 flex flex-col gap-4">
                <div>
                    <h2 className="text-lg font-semibold">Register a coin vendo</h2>
                    <p className="text-sm text-foreground/60">
                        Each device receives its own credential. The full credential is displayed only after registration or rotation.
                    </p>
                </div>
                <div className="flex flex-col gap-3 sm:flex-row">
                    <div className="flex-1 space-y-1.5">
                        <Label htmlFor="vendo-name">Vendo name</Label>
                        <Input
                            id="vendo-name"
                            value={name}
                            maxLength={80}
                            placeholder="e.g. Front Gate Vendo"
                            onChange={(event) => setName(event.target.value)}
                        />
                    </div>
                    <div className="flex items-end">
                        <Button onClick={createVendo} disabled={saving || !name.trim()}>
                            {saving ? <Loader2 className="mr-2 animate-spin" size={16} /> : <Plus className="mr-2" size={16} />}
                            Register Vendo
                        </Button>
                    </div>
                </div>
            </section>

            {credentialNotice && (
                <section className="rounded-xl border border-emerald-500/30 bg-emerald-500/5 p-5 flex flex-col gap-3">
                    <div>
                        <h2 className="font-semibold text-emerald-600">Save the device credential — {credentialNotice.vendoName}</h2>
                        <p className="text-sm text-foreground/60">
                            Save both values in the device configuration. The full device credential is shown only once after registration or rotation; it cannot be retrieved later.
                        </p>
                    </div>
                    <div className="space-y-1.5">
                        <Label>Vendo ID</Label>
                        <div className="flex flex-col gap-2 sm:flex-row">
                            <Input
                                readOnly
                                value={credentialNotice.vendoId}
                                className="font-mono text-xs"
                                onFocus={(event) => event.currentTarget.select()}
                            />
                            <Button variant="outline" onClick={() => void copyText(credentialNotice.vendoId, "Vendo ID")}>
                                <Copy className="mr-2" size={16} /> Copy ID
                            </Button>
                        </div>
                    </div>
                    <div className="space-y-1.5">
                        <Label>Device Credential (one-time)</Label>
                        <div className="flex flex-col gap-2 sm:flex-row">
                            <Input
                                readOnly
                                value={credentialNotice.credential}
                                className="font-mono text-xs"
                                onFocus={(event) => event.currentTarget.select()}
                            />
                            <Button variant="outline" onClick={() => void copyText(credentialNotice.credential, "Device credential")}>
                                <Copy className="mr-2" size={16} /> Copy credential
                            </Button>
                        </div>
                    </div>
                    <div className="flex justify-end">
                        <Button variant="outline" onClick={() => setCredentialNotice(null)}>Close</Button>
                    </div>
                </section>
            )}

            <section className="rounded-xl border border-border p-5 flex flex-col gap-4">
                <div className="flex items-center justify-between gap-3">
                    <div>
                        <h2 className="text-lg font-semibold">Registered vendos</h2>
                        <p className="text-sm text-foreground/60">Online status and admin enablement are independent.</p>
                    </div>
                    <Button variant="outline" size="icon" onClick={() => void loadVendos()} disabled={loading} aria-label="Refresh vendos">
                        {loading ? <Loader2 className="animate-spin" size={16} /> : <RefreshCw size={16} />}
                    </Button>
                </div>

                {loading ? (
                    <div className="flex justify-center p-8"><Loader2 className="animate-spin" /></div>
                ) : vendos.length === 0 ? (
                    <p className="rounded-lg bg-foreground/5 p-5 text-center text-sm text-foreground/60">
                        No vendos registered yet.
                    </p>
                ) : (
                    <div className="flex flex-col gap-3">
                        {vendos.map((vendo) => (
                            <article key={vendo.vendo_id} className="rounded-lg border border-border p-4 flex flex-col gap-3">
                                <div className="flex flex-col gap-2 sm:flex-row sm:items-start sm:justify-between">
                                    <div className="min-w-0">
                                        <h3 className="font-semibold break-words">{vendo.name}</h3>
                                        <div className="mt-1 flex flex-col gap-1 sm:flex-row sm:items-center">
                                            <p className="text-xs text-foreground/60">Vendo ID:</p>
                                            <p className="font-mono text-xs text-foreground/70 break-all">{vendo.vendo_id}</p>
                                            <Button
                                                size="sm"
                                                variant="ghost"
                                                className="h-7 self-start px-2"
                                                onClick={() => void copyText(vendo.vendo_id, "Vendo ID")}
                                            >
                                                <Copy className="mr-1" size={13} /> Copy ID
                                            </Button>
                                        </div>
                                        <p className="mt-2 text-sm text-foreground/70">
                                            ₱{vendo.coin_value_per_pulse} per pulse · {vendo.pulse_debounce_ms} ms debounce · {vendo.pulse_batch_delay_ms} ms batching
                                        </p>
                                        <p className="mt-2 text-xs text-foreground/60">
                                            Physical controller: {vendo.physical_mac || "MAC not assigned"} · {vendo.static_ip || "Static IP not assigned"}
                                        </p>
                                        <div className="mt-2 flex flex-wrap gap-2 text-xs">
                                            <span className={vendo.online ? "rounded-full bg-emerald-500/10 px-2 py-1 text-emerald-600" : "rounded-full bg-foreground/5 px-2 py-1 text-foreground/60"}>
                                                {vendo.online ? "Online" : "Offline"}
                                            </span>
                                            <span className={vendo.enabled ? "rounded-full bg-emerald-500/10 px-2 py-1 text-emerald-600" : "rounded-full bg-amber-500/10 px-2 py-1 text-amber-600"}>
                                                {vendo.enabled ? "Enabled" : "Disabled"}
                                            </span>
                                            <span className="rounded-full bg-foreground/5 px-2 py-1 text-foreground/60">
                                                {vendo.credential_active ? "Credential active" : "Credential revoked"}
                                            </span>
                                        </div>
                                    </div>
                                    <p className="text-xs text-foreground/50">
                                        Added {new Date(vendo.created_at * 1000).toLocaleString()}
                                    </p>
                                </div>
                                <div className="flex flex-wrap gap-2 border-t border-border pt-3">
                                    <Button
                                        size="sm"
                                        variant="outline"
                                        disabled={busyId === vendo.vendo_id}
                                        onClick={() => void configureVendoNetwork(vendo)}
                                    >
                                        Set physical MAC / IP
                                    </Button>
                                    <Button
                                        size="sm"
                                        variant="outline"
                                        disabled={busyId === vendo.vendo_id}
                                        onClick={() => void updatePulseSettings(vendo)}
                                    >
                                        Edit pulse settings
                                    </Button>
                                    <Button
                                        size="sm"
                                        variant="outline"
                                        disabled={busyId === vendo.vendo_id}
                                        onClick={() => void renameVendo(vendo)}
                                    >
                                        <Pencil className="mr-1" size={14} /> Rename
                                    </Button>
                                    <Button
                                        size="sm"
                                        variant="outline"
                                        disabled={busyId === vendo.vendo_id}
                                        onClick={() => void updateVendo(vendo, vendo.enabled ? "disable" : "enable")}
                                    >
                                        {busyId === vendo.vendo_id && <Loader2 className="mr-2 animate-spin" size={14} />}
                                        {vendo.enabled ? "Disable" : "Enable"}
                                    </Button>
                                    <Button
                                        size="sm"
                                        variant="outline"
                                        disabled={busyId === vendo.vendo_id || !vendo.credential_active}
                                        onClick={() => void updateVendo(vendo, "rotate")}
                                    >
                                        <RotateCw className="mr-1" size={14} /> Rotate credential
                                    </Button>
                                    <Button
                                        size="sm"
                                        variant="destructive"
                                        disabled={busyId === vendo.vendo_id || !vendo.credential_active}
                                        onClick={() => void updateVendo(vendo, "revoke")}
                                    >
                                        <ShieldOff className="mr-1" size={14} /> Revoke
                                    </Button>
                                    <Button
                                        size="sm"
                                        variant="destructive"
                                        disabled={busyId === vendo.vendo_id}
                                        onClick={() => void updateVendo(vendo, "delete")}
                                    >
                                        <Trash2 className="mr-1" size={14} /> Delete
                                    </Button>
                                </div>
                            </article>
                        ))}
                    </div>
                )}
            </section>
        </div>
    );
}
