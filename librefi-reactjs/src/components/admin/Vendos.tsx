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
    credential: string;
};

export default function AdminVendos() {
    const [vendos, setVendos] = useState<Vendo[]>([]);
    const [name, setName] = useState("");
    const [loading, setLoading] = useState(true);
    const [saving, setSaving] = useState(false);
    const [busyId, setBusyId] = useState("");
    const [credentialNotice, setCredentialNotice] = useState<CredentialNotice | null>(null);
    const [ipRangeStart, setIpRangeStart] = useState("10.40.0.10");
    const [ipRangeEnd, setIpRangeEnd] = useState("10.40.0.50");
    const [suggestedIp, setSuggestedIp] = useState<string | null>(null);
    const [networkSaving, setNetworkSaving] = useState(false);
    const [vendoVlanStatus, setVendoVlanStatus] = useState<{ configured: boolean; interface_up: boolean; gateway: string; gateway_present: boolean; vlan_id: number } | null>(null);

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
            setIpRangeStart(data.ip_range?.start_ip || "10.40.0.10");
            setIpRangeEnd(data.ip_range?.end_ip || "10.40.0.50");
            setSuggestedIp(data.suggested_static_ip || null);
            const vlanResponse = await fetch(`/api/admin/vendos/network-status?payload=${encodeURIComponent(btoa(adminPayload({ action: "get" })))}`);
            if (vlanResponse.ok) {
                const vlanData = await vlanResponse.json();
                setVendoVlanStatus({
                    configured: vlanData.configured === true,
                    interface_up: vlanData.interface_up === true,
                    gateway: vlanData.gateway || "10.40.0.1",
                    gateway_present: vlanData.gateway_present === true,
                    vlan_id: Number(vlanData.vlan_id || 40),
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

    async function saveVendoIpRange() {
        setNetworkSaving(true);
        try {
            const response = await fetch("/api/admin/vendos/ip-range", {
                method: "PUT",
                headers: { "Content-Type": "application/json" },
                body: adminPayload({ start_ip: ipRangeStart.trim(), end_ip: ipRangeEnd.trim() }),
            });
            const data = await response.json();
            if (!response.ok || !data.ok) throw new Error(data.error || "Could not save Vendo IP range.");
            setSuggestedIp(data.suggested_static_ip || null);
            toast.success("Vendo IP range saved", {
                position: "top-center",
                description: "This range is only a reference for assigning Vendo static IPs. Configure DHCP reservations manually in OpenWrt.",
            });
            await loadVendos();
        } catch (error) {
            toast.error("Could not save Vendo IP range", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Network error.",
            });
        } finally {
            setNetworkSaving(false);
        }
    }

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

    async function copyCredential() {
        if (!credentialNotice) return;
        try {
            await navigator.clipboard.writeText(credentialNotice.credential);
            toast.success("Credential copied", { position: "top-center" });
        } catch {
            toast.error("Clipboard unavailable", {
                position: "top-center",
                description: "Select the credential field and copy it manually.",
            });
        }
    }

    return (
        <div className="mx-auto flex max-w-5xl flex-col gap-5 p-4 pt-0 pb-24">
            <section className="rounded-xl border border-border p-5 flex flex-col gap-3">
                <div>
                    <h2 className="text-lg font-semibold">Vendo network status (VLAN 40)</h2>
                    <p className="text-sm text-foreground/60">
                        VLAN 40, its gateway, DHCP scope, and firewall isolation are configured manually in OpenWrt. LibreFi only checks the existing interface and does not apply network changes.
                    </p>
                </div>
                <p className="text-sm">
                    Status: <span className="font-medium">{vendoVlanStatus?.interface_up && vendoVlanStatus?.gateway_present ? "Online · gateway verified" : vendoVlanStatus?.configured ? "Configured, but offline or gateway mismatch" : "Not configured in OpenWrt"}</span>
                    {" · "}Gateway: 10.40.0.1/24{" · "}VLAN ID: 40
                </p>
            </section>

            <section className="rounded-xl border border-border p-5 flex flex-col gap-4">
                <div>
                    <h2 className="text-lg font-semibold">Vendo DHCP address range</h2>
                    <p className="text-sm text-foreground/60">
                        Suggestions are selected from this range on the Vendo subnet (10.40.0.0/24). Saving does not apply DHCP changes.
                    </p>
                </div>
                <div className="flex flex-col gap-3 sm:flex-row">
                    <div className="flex-1 space-y-1.5">
                        <Label htmlFor="vendo-ip-start">Range start</Label>
                        <Input id="vendo-ip-start" value={ipRangeStart} onChange={(event) => setIpRangeStart(event.target.value)} placeholder="10.40.0.10" />
                    </div>
                    <div className="flex-1 space-y-1.5">
                        <Label htmlFor="vendo-ip-end">Range end</Label>
                        <Input id="vendo-ip-end" value={ipRangeEnd} onChange={(event) => setIpRangeEnd(event.target.value)} placeholder="10.40.0.50" />
                    </div>
                    <div className="flex items-end">
                        <Button onClick={() => void saveVendoIpRange()} disabled={networkSaving}>
                            {networkSaving && <Loader2 className="mr-2 animate-spin" size={16} />}
                            Save range
                        </Button>
                    </div>
                </div>
                <p className="text-xs text-foreground/50">
                    Next available suggestion: {suggestedIp || "No free address in the configured range"}
                </p>
                <p className="text-xs text-foreground/60 border-t border-border pt-3">
                    Configure the Vendo DHCP scope and each MAC/IP reservation manually in OpenWrt. LibreFi stores these values as reference information only.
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
                        <h2 className="font-semibold text-emerald-600">Save this credential — {credentialNotice.vendoName}</h2>
                        <p className="text-sm text-foreground/60">
                            This is the only time the full credential will be shown. Store it securely in the device configuration.
                        </p>
                    </div>
                    <div className="flex flex-col gap-2 sm:flex-row">
                        <Input
                            readOnly
                            value={credentialNotice.credential}
                            className="font-mono text-xs"
                            onFocus={(event) => event.currentTarget.select()}
                        />
                        <Button variant="outline" onClick={copyCredential}>
                            <Copy className="mr-2" size={16} /> Copy
                        </Button>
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
                                        <p className="font-mono text-xs text-foreground/50 break-all">{vendo.vendo_id}</p>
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
