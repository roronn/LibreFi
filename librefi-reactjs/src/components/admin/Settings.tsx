import { useEffect, useState } from "react";
import { adminQuery } from "#lib/utils";
import { Button } from "../ui/button";
import { Input } from "../ui/input";
import { Label } from "../ui/label";
import { toast } from "../ui/toast";
import { Loader2 } from "lucide-react";
import { Switch } from "../ui/switch";
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from "../ui/dialog";

export default function AdminSettings() {
    const [qos, setQos] = useState({ download: 0, upload: 0, global_download: 0, global_upload: 0 });
    const [wifi, setWifi] = useState({
        ssid_2g: "", key_2g: "", disabled_2g: false, supports_2g: true,
        ssid_5g: "", key_5g: "", disabled_5g: false, supports_5g: false
    });
    const [installationNetwork, setInstallationNetwork] = useState<{
        available?: boolean;
        message?: string;
        customer_interface?: string;
        device?: string;
        gateway?: string;
        netmask?: string;
        dns_port?: number;
        dhcp_start?: number;
        dhcp_limit?: number;
        dhcp_dns?: string;
        upstream_dns?: string[];
        luci_url?: string;
        apply_status?: { status: string; message: string; updated_at: number };
    } | null>(null);
    const [loadingNetwork, setLoadingNetwork] = useState(false);
    const [wifiGraceSeconds, setWifiGraceSeconds] = useState(420);
    const [wifiDetectionIntervalSeconds, setWifiDetectionIntervalSeconds] = useState(15);
    const [wifiDetectionTimeoutSeconds, setWifiDetectionTimeoutSeconds] = useState(120);
    const [loadingSessionSettings, setLoadingSessionSettings] = useState(false);
    const [creditValidityEnabled, setCreditValidityEnabled] = useState(false);
    const [creditValidityMultiplier, setCreditValidityMultiplier] = useState(1.5);
    const [loadingCreditValidity, setLoadingCreditValidity] = useState(false);
    const [coreVlanStatus, setCoreVlanStatus] = useState<{ configured?: boolean; interfaces?: Record<string, { device?: string; up?: boolean }> } | null>(null);
    const [mwanStatus, setMwanStatus] = useState<{ installed: boolean; service_enabled: boolean; running: boolean; routing_rules_present: boolean; interfaces_status: string; message: string } | null>(null);
    const [openWrtInterfaces, setOpenWrtInterfaces] = useState<{ name: string; proto?: string; device?: string; l3_device?: string; up: boolean; available: boolean; status: string }[]>([]);
    const [wanInterfacesLoading, setWanInterfacesLoading] = useState(false);
    const [wanInterfacesError, setWanInterfacesError] = useState("");
    const [wanInterfacesUpdatedAt, setWanInterfacesUpdatedAt] = useState<string | null>(null);
    const [mwanConfig, setMwanConfig] = useState<{ enabled: boolean; isps: { id: string; name: string; interface: string; enabled: boolean; weight: number; backup_only: boolean }[]; failback_delay_seconds: number }>({ enabled: false, isps: [], failback_delay_seconds: 300 });
    const [mwanConfigBusy, setMwanConfigBusy] = useState(false);
    const [mwanApplyBusy, setMwanApplyBusy] = useState(false);
    const [mwanInstallBusy, setMwanInstallBusy] = useState(false);


    const [loadingQos, setLoadingQos] = useState(false);
    const [loadingWifi, setLoadingWifi] = useState(false);
    const [currentAdminPassword, setCurrentAdminPassword] = useState("");
    const [newAdminPassword, setNewAdminPassword] = useState("");
    const [confirmAdminPassword, setConfirmAdminPassword] = useState("");
    const [changingAdminPassword, setChangingAdminPassword] = useState(false);
    const [usbBackup, setUsbBackup] = useState<{ enabled: boolean; connected: boolean; backups: string[]; message: string; backup_active?: boolean; attempts?: number; failed?: boolean }>({ enabled: false, connected: false, backups: [], message: "Loading USB backup status..." });
    const [usbBackupBusy, setUsbBackupBusy] = useState(false);
    const defaultBranding = {
        title: "//NetSnꝍpPisoWifi", subtitle: "",
        slash_color: "#facc15", title_color: "#000000",
        title_font_size: 24, title_font_weight: 800, title_letter_spacing: "-0.025em",
        slash_font_size: 30, slash_letter_spacing: "-0.22em",
        subtitle_color: "#000000", subtitle_font_size: 14, subtitle_font_weight: 400
    };
    const [branding, setBranding] = useState(defaultBranding);
    const [brandingBusy, setBrandingBusy] = useState(false);

    async function loadSettings() {
        const query = adminQuery({ action: "get" });

        const resQos = await fetch(`/api/admin/qos?payload=${encodeURIComponent(query)}`);
        if (resQos.ok) {
            const data = await resQos.json();
            setQos({
                download: data.download || 0,
                upload: data.upload || 0,
                global_download: data.global_download || 0,
                global_upload: data.global_upload || 0
            });
        }

        const resWifi = await fetch(`/api/admin/wifi?payload=${encodeURIComponent(query)}`);
        if (resWifi.ok) {
            const data = await resWifi.json();
            setWifi(data);
        }

        const resNetwork = await fetch(`/api/admin/network?payload=${encodeURIComponent(query)}`);
        if (resNetwork.ok) setInstallationNetwork(await resNetwork.json());

        const resCreditValidity = await fetch(`/api/admin/credit-validity-settings?payload=${encodeURIComponent(query)}`);
        if (resCreditValidity.ok) {
            const data = await resCreditValidity.json();
            setCreditValidityEnabled(data.enabled === true);
            setCreditValidityMultiplier(Math.max(1.5, Number(data.multiplier_tenths || 15) / 10));
        }

        const resBranding = await fetch(`/api/admin/branding?payload=${encodeURIComponent(query)}`);
        if (resBranding.ok) {
            const data = await resBranding.json();
            setBranding({ ...defaultBranding, ...data });
        }

        const resSession = await fetch(`/api/admin/session-settings?payload=${encodeURIComponent(query)}`);
        if (resSession.ok) {
            const data = await resSession.json();
            setWifiGraceSeconds(data.wifi_grace_seconds || 420);
            setWifiDetectionIntervalSeconds(data.wifi_detection_interval_seconds || 15);
            setWifiDetectionTimeoutSeconds(data.wifi_detection_timeout_seconds || 120);
        }
    }

    useEffect(() => {
        loadSettings();
        refreshCoreVlanStatus();
        refreshUsbBackup();
        refreshMwanStatus();
        refreshWanInterfaces();
        loadMwanConfig();
        const statusInterval = window.setInterval(refreshUsbBackup, 5000);
        const mwanInterval = window.setInterval(refreshMwanStatus, 15000);
        return () => {
            window.clearInterval(statusInterval);
            window.clearInterval(mwanInterval);
        };
    }, []);

    async function refreshCoreVlanStatus() {
        try {
            const query = adminQuery({ action: "get" });
            const response = await fetch(`/api/admin/network/vlan-status?payload=${encodeURIComponent(query)}`);
            if (response.ok) setCoreVlanStatus(await response.json());
        } catch {
            setCoreVlanStatus(null);
        }
    }

    async function refreshMwanStatus() {
        try {
            const query = adminQuery({ action: "get" });
            const response = await fetch(`/api/admin/multi-wan/status?payload=${encodeURIComponent(query)}`);
            if (response.ok) setMwanStatus(await response.json());
        } catch {
            setMwanStatus(null);
        }
    }


    async function refreshWanInterfaces(showToast = false) {
        setWanInterfacesLoading(true);
        setWanInterfacesError("");
        try {
            const query = adminQuery({ action: "get" });
            const response = await fetch(`/api/admin/multi-wan/interfaces?payload=${encodeURIComponent(query)}`);
            const data = await response.json().catch(() => ({}));
            if (!response.ok) throw new Error(data.error || "Unable to read OpenWrt logical interfaces.");
            setOpenWrtInterfaces(Array.isArray(data.interfaces) ? data.interfaces : []);
            setWanInterfacesUpdatedAt(new Date().toLocaleString());
            if (showToast) {
                toast.success("OpenWrt interfaces refreshed", {
                    position: "top-center",
                    description: `${Array.isArray(data.interfaces) ? data.interfaces.length : 0} configured logical interfaces detected.`
                });
            }
        } catch (error) {
            const message = error instanceof Error ? error.message : "Unable to read OpenWrt logical interfaces.";
            setWanInterfacesError(message);
            if (showToast) {
                toast.error("Interface refresh failed", { position: "top-center", description: message });
            }
        } finally {
            setWanInterfacesLoading(false);
        }
    }

    async function loadMwanConfig() {
        try {
            const query = adminQuery({ action: "get" });
            const response = await fetch(`/api/admin/multi-wan?payload=${encodeURIComponent(query)}`);
            if (!response.ok) throw new Error("Unable to load saved ISP settings.");
            const data = await response.json();
            if (data.config) setMwanConfig(data.config);
        } catch (error) {
            toast.error("ISP settings unavailable", { position: "top-center", description: error instanceof Error ? error.message : "Unable to load saved ISP settings." });
        }
    }

    function addMwanIsp() {
        if (mwanConfig.isps.length >= 5) return;
        let number = 1;
        while (mwanConfig.isps.some(isp => isp.id === `isp${number}`)) number += 1;
        const id = `isp${number}`;
        const candidates = ["wan", ...Array.from({ length: 4 }, (_, index) => `wan${index + 2}`)];
        const iface = candidates.find(candidate => !mwanConfig.isps.some(isp => isp.interface === candidate)) || "";
        setMwanConfig(current => ({ ...current, isps: [...current.isps, { id, name: `ISP ${number}`, interface: iface, enabled: true, weight: 1, backup_only: false }] }));
    }

    async function saveMwanConfig() {
        setMwanConfigBusy(true);
        try {
            const response = await fetch("/api/admin/multi-wan", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(mwanConfig) });
            const data = await response.json().catch(() => ({}));
            if (!response.ok) throw new Error(data.error || "Unable to save ISP settings.");
            toast.success("ISP settings saved", { position: "top-center", description: "Settings are saved in LibreFi. Select Apply Multi-ISP to activate OpenWrt routing." });
            await loadMwanConfig();
        } catch (error) {
            toast.error("Could not save ISP settings", { position: "top-center", description: error instanceof Error ? error.message : "Unable to save ISP settings." });
        } finally { setMwanConfigBusy(false); }
    }



    async function installMwanPackage() {
        setMwanInstallBusy(true);
        try {
            const response = await fetch("/api/admin/multi-wan/install", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: "{}"
            });
            const data = await response.json().catch(() => ({}));
            if (!response.ok) throw new Error(data.error || "Unable to install mwan3.");
            toast.success("mwan3 installed", { position: "top-center", description: data.message || "OpenWrt mwan3 package installed." });
            await refreshMwanStatus();
        } catch (error) {
            toast.error("mwan3 installation failed", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Unable to install mwan3."
            });
        } finally {
            setMwanInstallBusy(false);
        }
    }

    async function applyMwanConfig() {
        setMwanApplyBusy(true);
        try {
            const response = await fetch("/api/admin/multi-wan/apply", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify(mwanConfig)
            });
            const data = await response.json().catch(() => ({}));
            if (!response.ok) throw new Error(data.error || "Unable to apply Multi-ISP routing.");
            toast.success("Multi-ISP routing applied", {
                position: "top-center",
                description: data.message || "OpenWrt mwan3 configuration applied and verified."
            });
            await refreshMwanStatus();
        } catch (error) {
            toast.error("Multi-ISP apply failed", {
                position: "top-center",
                description: error instanceof Error ? error.message : "Unable to apply Multi-ISP routing."
            });
        } finally {
            setMwanApplyBusy(false);
        }
    }

    const primaryWeightTotal = mwanConfig.isps.filter(isp => isp.enabled && !isp.backup_only && isp.weight > 0).reduce((total, isp) => total + isp.weight, 0);
    const primaryShares = mwanConfig.isps.filter(isp => isp.enabled && !isp.backup_only && isp.weight > 0).map(isp => ({ id: isp.id, percent: primaryWeightTotal ? isp.weight * 100 / primaryWeightTotal : 0 }));

    async function refreshUsbBackup() {
        try {
            const query = adminQuery({ action: "get" });
            const response = await fetch(`/api/admin/usb-backup?payload=${encodeURIComponent(query)}`);
            const data = await response.json();
            if (response.ok) setUsbBackup(data);
        } catch {
            setUsbBackup(current => ({ ...current, connected: false, message: "Unable to read USB backup status." }));
        }
    }

    async function setUsbBackupEnabled(enabled: boolean) {
        setUsbBackupBusy(true);
        try {
            const response = await fetch("/api/admin/usb-backup", {
                method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ enabled })
            });
            const data = await response.json().catch(() => ({}));
            if (!response.ok) throw new Error(data.error || "Unable to update USB backup setting.");
            await refreshUsbBackup();
            toast.success("Saved", { position: "top-center", description: enabled
                ? "USB backup enabled. Each operation allows up to 12 consecutive failed attempts."
                : "USB backup disabled. Existing backup files will be left untouched." });
        } catch (error) {
            toast.error("Error", { position: "top-center", description: error instanceof Error ? error.message : "Unable to update USB backup setting." });
        } finally { setUsbBackupBusy(false); }
    }

    async function runUsbBackup() {
        setUsbBackupBusy(true);
        try {
            const response = await fetch("/api/admin/usb-backup/run", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" });
            const data = await response.json().catch(() => ({}));
            if (!response.ok) throw new Error(data.error || "Backup failed.");
            await refreshUsbBackup();
            toast.success("Backup started", { position: "top-center", description: "Backup runs in the background with a hard-coded limit of 12 consecutive failed attempts." });
        } catch (error) {
            toast.error("Backup failed", { position: "top-center", description: error instanceof Error ? error.message : "Backup failed." });
        } finally { setUsbBackupBusy(false); }
    }

    async function restoreUsbBackup(filename: string) {
        if (!window.confirm(`Restore ${filename}? This replaces the current LibreFi database. LibreFi will first create a safety backup of the current database on this USB drive.`)) return;
        setUsbBackupBusy(true);
        try {
            const response = await fetch("/api/admin/usb-backup/restore", {
                method: "POST", headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ filename, confirm: true })
            });
            const data = await response.json().catch(() => ({}));
            if (!response.ok) throw new Error(data.error || "Restore failed.");
            toast.success("Restore complete", { position: "top-center", description: "Database restored. Admin may require you to sign in again." });
            await refreshUsbBackup();
        } catch (error) {
            toast.error("Restore failed", { position: "top-center", description: error instanceof Error ? error.message : "Restore failed." });
        } finally { setUsbBackupBusy(false); }
    }

    async function refreshInstallationNetwork() {
        setLoadingNetwork(true);
        try {
            const response = await fetch("/api/admin/network/refresh", {
                method: "POST", headers: { "Content-Type": "application/json" }, body: "{}"
            });
            const data = await response.json().catch(() => ({}));
            if (!response.ok) throw new Error(data.error || "Unable to refresh OpenWrt network status.");
            setInstallationNetwork(data);
            toast.success("Network status refreshed", { position: "top-center", description: "OpenWrt values were read and LibreFi's captive-portal runtime rules were synchronized." });
            await refreshCoreVlanStatus();
        } catch (error) {
            toast.error("Network refresh failed", { position: "top-center", description: error instanceof Error ? error.message : "Unable to refresh OpenWrt network status." });
        } finally { setLoadingNetwork(false); }
    }

    async function saveBranding() {
        setBrandingBusy(true);
        try {
            const response = await fetch("/api/admin/branding", {
                method: "POST", headers: { "Content-Type": "application/json" },
                body: JSON.stringify(branding)
            });
            const data = await response.json().catch(() => ({}));
            if (!response.ok) throw new Error(data.error || "Unable to save customer branding.");
            toast.success("Customer branding saved", { position: "top-center", description: "The customer header now uses the saved title and styling." });
        } catch (error) {
            toast.error("Could not save customer branding", { position: "top-center", description: error instanceof Error ? error.message : "Unable to save customer branding." });
        } finally { setBrandingBusy(false); }
    }

    async function saveSessionSettings() {
        setLoadingSessionSettings(true);
        try {
            const response = await fetch("/api/admin/session-settings", {
                method: "POST", headers: { "Content-Type": "application/json" },
                body: JSON.stringify({
                    wifi_grace_seconds: wifiGraceSeconds,
                    wifi_detection_interval_seconds: wifiDetectionIntervalSeconds,
                    wifi_detection_timeout_seconds: wifiDetectionTimeoutSeconds
                })
            });
            const data = await response.json().catch(() => ({}));
            if (!response.ok) throw new Error(data.error || "Failed to save customer session settings.");
            toast.success("Saved", { position: "top-center", description: "Customer Wi-Fi detection and grace settings updated." });
        } catch (error) {
            toast.error("Error", { position: "top-center", description: error instanceof Error ? error.message : "Failed to save customer session settings." });
        } finally { setLoadingSessionSettings(false); }
    }


    async function saveCreditValidity() {
        setLoadingCreditValidity(true);
        try {
            const response = await fetch("/api/admin/credit-validity-settings", {
                method: "POST", headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ enabled: creditValidityEnabled, multiplier_tenths: Math.max(15, Math.round(creditValidityMultiplier * 10)) })
            });
            const data = await response.json().catch(() => ({}));
            if (!response.ok) throw new Error(data.error || "Failed to save credit validity settings.");
            toast.success("Saved", { position: "top-center", description: creditValidityEnabled
                ? "Validity is enabled for new coin payments and voucher redemptions."
                : "Validity is disabled. Existing and new credits will not expire by validity." });
        } catch (error) {
            toast.error("Error", { position: "top-center", description: error instanceof Error ? error.message : "Failed to save credit validity settings." });
        } finally { setLoadingCreditValidity(false); }
    }

    async function saveQos() {
        setLoadingQos(true);
        const res = await fetch("/api/admin/qos", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(qos)
        });
        if (res.ok) {
            toast.success("Success", { position: "top-center", description: "QoS settings applied successfully." });
        } else {
            toast.error("Error", { position: "top-center", description: "Failed to apply QoS settings." });
        }
        setLoadingQos(false);
    }

    async function changeAdminPassword() {
        if (newAdminPassword !== confirmAdminPassword) {
            toast.error("Error", { position: "top-center", description: "The new passwords do not match." });
            return;
        }
        setChangingAdminPassword(true);
        try {
            const response = await fetch("/api/admin/auth/change-password", {
                method: "POST", headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ current_password: currentAdminPassword, new_password: newAdminPassword })
            });
            const data = await response.json().catch(() => ({}));
            if (!response.ok) throw new Error(data.error || "Unable to change admin password.");
            setCurrentAdminPassword(""); setNewAdminPassword(""); setConfirmAdminPassword("");
            toast.success("Success", { position: "top-center", description: "Admin password changed. Other admin sessions have been signed out." });
        } catch (error) {
            toast.error("Error", { position: "top-center", description: error instanceof Error ? error.message : "Unable to change admin password." });
        } finally { setChangingAdminPassword(false); }
    }

    async function saveWifi() {
        setLoadingWifi(true);
        const res = await fetch("/api/admin/wifi", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(wifi)
        });
        if (res.ok) {
            toast.success("Success", { position: "top-center", description: "WiFi configuration updated successfully." });
        } else {
            toast.error("Error", { position: "top-center", description: "Failed to update WiFi configuration." });
        }
        setLoadingWifi(false);
    }

    return (
        <div className="p-4 pt-0 flex flex-col gap-6 pb-20 mx-auto">
            <div className="border border-border p-6 rounded-xl flex flex-col gap-4">
                <div>
                    <h2 className="text-lg font-semibold">Customer Branding</h2>
                    <p className="text-sm text-foreground/60">Edit the customer-page title, subtitle, colors, and typography. Changes affect only the customer header.</p>
                </div>
                <div className="grid gap-3 sm:grid-cols-2">
                    <div className="space-y-1.5 sm:col-span-2"><Label>Title</Label><Input maxLength={80} value={branding.title} onChange={e => setBranding(current => ({ ...current, title: e.target.value }))} /></div>
                    <div className="space-y-1.5 sm:col-span-2"><Label>Subtitle</Label><Input maxLength={120} value={branding.subtitle} onChange={e => setBranding(current => ({ ...current, subtitle: e.target.value }))} placeholder="Leave blank to hide the subtitle" /></div>
                    <div className="space-y-1.5"><Label>Title color</Label><Input type="color" value={branding.title_color} onChange={e => setBranding(current => ({ ...current, title_color: e.target.value }))} /></div>
                    <div className="space-y-1.5"><Label>Slash (//) color</Label><Input type="color" value={branding.slash_color} onChange={e => setBranding(current => ({ ...current, slash_color: e.target.value }))} /></div>
                    <div className="space-y-1.5"><Label>Title font size (px)</Label><Input type="number" min={12} max={48} value={branding.title_font_size} onChange={e => setBranding(current => ({ ...current, title_font_size: Math.max(12, Math.min(48, Number(e.target.value) || 24)) }))} /></div>
                    <div className="space-y-1.5"><Label>Title font weight</Label><select className="h-10 w-full rounded-md border border-input bg-background px-3 text-sm" value={branding.title_font_weight} onChange={e => setBranding(current => ({ ...current, title_font_weight: Number(e.target.value) }))}><option value={600}>Semi-bold</option><option value={700}>Bold</option><option value={800}>Extra-bold</option><option value={900}>Black</option></select></div>
                    <div className="space-y-1.5"><Label>Slash font size (px)</Label><Input type="number" min={18} max={48} value={branding.slash_font_size} onChange={e => setBranding(current => ({ ...current, slash_font_size: Math.max(18, Math.min(48, Number(e.target.value) || 30)) }))} /></div>
                    <div className="space-y-1.5"><Label>Slash letter spacing</Label><select className="h-10 w-full rounded-md border border-input bg-background px-3 text-sm" value={branding.slash_letter_spacing} onChange={e => setBranding(current => ({ ...current, slash_letter_spacing: e.target.value }))}><option value="-0.22em">Extra tight (default)</option><option value="-0.1em">Tight</option><option value="0em">Normal</option><option value="0.025em">Wide</option></select></div>
                    <div className="space-y-1.5"><Label>Subtitle color</Label><Input type="color" value={branding.subtitle_color} onChange={e => setBranding(current => ({ ...current, subtitle_color: e.target.value }))} /></div>
                    <div className="space-y-1.5"><Label>Subtitle font size (px)</Label><Input type="number" min={10} max={32} value={branding.subtitle_font_size} onChange={e => setBranding(current => ({ ...current, subtitle_font_size: Math.max(10, Math.min(32, Number(e.target.value) || 14)) }))} /></div>
                    <div className="space-y-1.5"><Label>Subtitle font weight</Label><select className="h-10 w-full rounded-md border border-input bg-background px-3 text-sm" value={branding.subtitle_font_weight} onChange={e => setBranding(current => ({ ...current, subtitle_font_weight: Number(e.target.value) }))}><option value={400}>Normal</option><option value={500}>Medium</option><option value={600}>Semi-bold</option><option value={700}>Bold</option><option value={800}>Extra-bold</option></select></div>
                    <div className="space-y-1.5"><Label>Title letter spacing</Label><select className="h-10 w-full rounded-md border border-input bg-background px-3 text-sm" value={branding.title_letter_spacing} onChange={e => setBranding(current => ({ ...current, title_letter_spacing: e.target.value }))}><option value="-0.05em">Tight</option><option value="-0.025em">Slightly tight (default)</option><option value="0em">Normal</option><option value="0.025em">Wide</option><option value="0.05em">Wider</option></select></div>
                </div>
                <div className="rounded-lg border border-border p-4">
                    <p className="mb-2 text-xs text-foreground/60">Live preview</p>
                    <div className="text-center">
                        <div style={{ color: branding.title_color, fontSize: branding.title_font_size, fontWeight: branding.title_font_weight, letterSpacing: branding.title_letter_spacing, lineHeight: 1.2 }}>
                            {branding.title.startsWith("//") && <span style={{ color: branding.slash_color, fontSize: branding.slash_font_size, fontWeight: 900, letterSpacing: branding.slash_letter_spacing }}>//</span>}
                            {branding.title.startsWith("//") ? branding.title.slice(2).split("ꝍ").map((part, index, parts) => <span key={index}>{part}{index < parts.length - 1 && <span style={{ fontSize: branding.slash_font_size }}>ꝍ</span>}</span>) : branding.title}
                        </div>
                        {branding.subtitle && <p style={{ color: branding.subtitle_color, fontSize: branding.subtitle_font_size, fontWeight: branding.subtitle_font_weight }}>{branding.subtitle}</p>}
                    </div>
                </div>
                <div className="flex justify-end"><Button disabled={brandingBusy} onClick={saveBranding}>{brandingBusy ? <Loader2 className="animate-spin mr-2" size={16} /> : null}Save Customer Branding</Button></div>
            </div>
            <div className="border border-border p-6 rounded-xl flex flex-col gap-4">
                <div className="flex items-start justify-between gap-4">
                    <div>
                        <h2 className="text-lg font-semibold">USB Database Backup</h2>
                        <p className="text-sm text-foreground/60">When enabled, LibreFi saves a consistent database snapshot to USB once per Philippine calendar day. Each backup has a hard-coded limit of 12 consecutive failed attempts. Retry intervals increase from 10 seconds to 30 seconds, 1 minute, then 5 minutes. Backups older than 7 days are removed from the current USB only.</p>
                    </div>
                    <Switch checked={usbBackup.enabled} disabled={usbBackupBusy} onCheckedChange={setUsbBackupEnabled} />
                </div>
                <div className="rounded-md border border-border p-3 text-sm">
                    <p className={`font-medium ${usbBackup.failed ? "text-destructive" : ""}`}>{usbBackup.enabled ? (usbBackup.connected ? "USB storage connected" : "Waiting for USB storage") : "USB backup is off"}</p>
                    <p className="text-foreground/60 mt-1">{usbBackup.message}</p>
                    {usbBackup.backup_active && <p className="mt-1 text-xs text-foreground/60">Consecutive failed attempts: {usbBackup.attempts || 0} / 12</p>}
                    {usbBackup.enabled && <p className="text-xs text-foreground/50 mt-2">Backup folder: librefi-backups. USB drives are identified by filesystem UUID; LibreFi does not format drives or delete unrelated files.</p>}
                </div>
                <div className="flex flex-wrap items-center gap-2">
                    <Button disabled={!usbBackup.enabled || !usbBackup.connected || usbBackupBusy} onClick={runUsbBackup}>
                        {usbBackupBusy ? <Loader2 className="animate-spin mr-2" size={16} /> : null}Back Up Now
                    </Button>
                    <Button variant="outline" disabled={usbBackupBusy} onClick={refreshUsbBackup}>Refresh USB Status</Button>
                </div>
                {usbBackup.enabled && usbBackup.backups.length > 0 && (
                    <div className="space-y-2">
                        <h3 className="font-semibold text-sm">Available backups</h3>
                        {usbBackup.backups.map(filename => (
                            <div key={filename} className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border p-3">
                                <span className="text-sm font-mono">{filename}</span>
                                <Button size="sm" variant="outline" disabled={usbBackupBusy || !usbBackup.connected} onClick={() => restoreUsbBackup(filename)}>Restore</Button>
                            </div>
                        ))}
                    </div>
                )}
                <p className="text-xs text-foreground/50">Restore first creates a safety backup of the current database. The selected backup is validated before the live database is changed. Restart LibreFi after restore so runtime session state reloads. The current USB's backup files are not overwritten by restore.</p>
            </div>
            <div className="border border-border p-6 rounded-xl flex flex-col gap-4">
                <div><h2 className="text-lg font-semibold">Multi-ISP</h2><p className="text-sm text-foreground/60">Configure up to five existing OpenWrt WAN interfaces. LibreFi generates and applies mwan3 load-balancing and failover policies. WAN interfaces, VLANs, DHCP and firewall zones must already exist in OpenWrt.</p></div>
                <div className="rounded-lg border border-border p-4 space-y-3">
                    <div className="rounded-md bg-muted/50 p-3 space-y-2 text-sm">
                        <h4 className="font-medium">Add a new WAN interface in LuCI</h4>
                        <ol className="list-decimal pl-5 space-y-1 text-foreground/70">
                            <li>Go to <strong>Network → Interfaces → Add new interface</strong>.</li>
                            <li>Enter a name (e.g. <code>wan3</code>) and select your ISP's protocol (usually <strong>DHCP client</strong>).</li>
                            <li>Select the existing VLAN/device connected to that ISP (e.g. <code>br-lan.X</code>).</li>
                            <li>Assign it to the <strong>wan</strong> firewall zone, if applicable.</li>
                            <li>Click <strong>Create interface → Save & Apply</strong>.</li>
                            <li>Return to LibreFi, click <strong>Refresh</strong>, and use the new interface.</li>
                        </ol>
                        <p className="text-xs text-foreground/60"><strong>Note:</strong> The VLAN/device and managed-switch ports must be configured beforehand. Creating a logical interface does not configure them. Do not reuse a device assigned to another ISP.</p>
                    </div>
                    <div className="flex items-start justify-between gap-3">
                        <div>
                            <h3 className="font-medium">Detected OpenWrt Interfaces</h3>
                            <p className="text-xs text-foreground/60">Refresh reads the current configuration and runtime state only; it does not change OpenWrt networking.</p>
                        </div>
                        <Button size="sm" variant="outline" disabled={wanInterfacesLoading} onClick={() => refreshWanInterfaces(true)}>
                            {wanInterfacesLoading ? <Loader2 className="animate-spin mr-2" size={16} /> : null}Refresh
                        </Button>
                    </div>
                    {wanInterfacesError && <p className="rounded-md border border-destructive/30 bg-destructive/5 p-3 text-sm text-destructive">{wanInterfacesError}</p>}
                    {!wanInterfacesError && openWrtInterfaces.length === 0 && (
                        <p className="text-sm text-foreground/60">{wanInterfacesLoading ? "Reading OpenWrt interfaces..." : "No logical interfaces detected yet. Refresh when LibreFi is running on the OpenWrt device."}</p>
                    )}
                    {openWrtInterfaces.length > 0 && (
                        <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
                            {openWrtInterfaces.map(iface => (
                                <div key={iface.name} className="flex items-center justify-between gap-2 rounded-md bg-muted/60 px-3 py-2">
                                    <div className="min-w-0">
                                        <p className="font-medium text-sm">{iface.name}</p>
                                        <p className="text-xs text-foreground/50 truncate">{[iface.proto, iface.l3_device || iface.device].filter(Boolean).join(" · ") || "Logical interface"}</p>
                                    </div>
                                    <span className={`shrink-0 rounded-md px-2 py-1 text-xs ${iface.status === "Up" ? "bg-green-500/10 text-green-600" : iface.status === "Down" ? "bg-amber-500/10 text-amber-600" : "bg-muted text-foreground/60"}`}>{iface.status}</span>
                                </div>
                            ))}
                        </div>
                    )}
                    {wanInterfacesUpdatedAt && <p className="text-xs text-foreground/50">Last refreshed: {wanInterfacesUpdatedAt}</p>}
                    <datalist id="openwrt-wan-interface-options">
                        {openWrtInterfaces.map(iface => <option key={iface.name} value={iface.name} />)}
                    </datalist>
                    <p className="text-xs text-foreground/50">Detected interfaces are offered as suggestions in each ISP's logical-interface field. Choose WAN interfaces only; LAN and loopback interfaces may also appear in this list.</p>
                </div>
                <div className="flex items-center justify-between gap-4"><div><Label>Enable multi-ISP routing</Label><p className="text-xs text-foreground/50">When enabled and applied, LibreFi manages mwan3 routing. Existing OpenWrt interface, VLAN and firewall configuration is preserved.</p></div><Switch checked={mwanConfig.enabled} onCheckedChange={enabled => setMwanConfig(current => ({ ...current, enabled }))} /></div>
                <div className="space-y-3">
                    {mwanConfig.isps.map((isp, index) => (
                        <div key={isp.id} className="rounded-lg border border-border p-4 space-y-3">
                            <div className="flex items-center justify-between gap-3"><h3 className="font-medium">ISP {index + 1}</h3><div className="flex items-center gap-2"><Label className="text-xs">Enabled</Label><Switch checked={isp.enabled} onCheckedChange={enabled => setMwanConfig(current => ({ ...current, isps: current.isps.map(item => item.id === isp.id ? { ...item, enabled } : item) }))} /><Button size="sm" variant="outline" onClick={() => setMwanConfig(current => ({ ...current, isps: current.isps.filter(item => item.id !== isp.id) }))}>Remove</Button></div></div>
                            <div className="grid gap-3 md:grid-cols-3">
                                <div className="space-y-1.5"><Label>ISP name</Label><Input maxLength={48} value={isp.name} onChange={e => setMwanConfig(current => ({ ...current, isps: current.isps.map(item => item.id === isp.id ? { ...item, name: e.target.value } : item) }))} /></div>
                                <div className="space-y-1.5"><Label>OpenWrt logical interface</Label><Input list="openwrt-wan-interface-options" maxLength={15} placeholder="Select or type e.g. wan" value={isp.interface} onChange={e => setMwanConfig(current => ({ ...current, isps: current.isps.map(item => item.id === isp.id ? { ...item, interface: e.target.value } : item) }))} /></div>
                                <div className="space-y-1.5"><Label>Weight (0–100)</Label><Input type="number" min={0} max={100} step={1} value={isp.weight} disabled={isp.backup_only} onChange={e => setMwanConfig(current => ({ ...current, isps: current.isps.map(item => item.id === isp.id ? { ...item, weight: Math.max(0, Math.min(100, Number(e.target.value) || 0)) } : item) }))} /></div>
                            </div>
                            <div className="flex items-center justify-between gap-3"><div><Label>Backup-only ISP</Label><p className="text-xs text-foreground/50">Use this ISP only when all primary ISPs are unhealthy.</p></div><Switch checked={isp.backup_only} onCheckedChange={backup_only => setMwanConfig(current => ({ ...current, isps: current.isps.map(item => item.id === isp.id ? { ...item, backup_only, weight: backup_only ? 0 : item.weight } : item) }))} /></div>
                            {!isp.backup_only && isp.enabled && isp.weight > 0 && <p className="text-xs text-foreground/60">Connection distribution: {primaryShares.find(item => item.id === isp.id)?.percent.toFixed(1) ?? "0.0"}% of new connections when all weighted ISPs are healthy.</p>}
                        </div>
                    ))}
                    {mwanConfig.isps.length < 5 && <Button variant="outline" onClick={addMwanIsp}>Add ISP</Button>}
                    {mwanConfig.isps.length === 0 && <p className="text-sm text-foreground/60">No ISP entries configured.</p>}
                </div>
                <div className="max-w-sm space-y-1.5"><Label>Failback recovery delay (seconds)</Label><Input type="number" min={30} max={3600} step={10} value={mwanConfig.failback_delay_seconds} onChange={e => setMwanConfig(current => ({ ...current, failback_delay_seconds: Math.max(30, Math.min(3600, Number(e.target.value) || 30)) }))} /><p className="text-xs text-foreground/50">Wait this long after recovery checks succeed before returning a recovered ISP to service.</p></div>
                {mwanConfig.enabled && primaryWeightTotal === 0 && <p className="text-sm text-destructive">At least one enabled primary ISP must have a weight greater than zero.</p>}
                {mwanConfig.isps.filter(isp => isp.enabled && isp.backup_only).length > 1 && <p className="text-sm text-destructive">Only one backup-only ISP is supported.</p>}
                <div className="flex flex-wrap justify-end gap-2"><Button variant="outline" disabled={mwanConfigBusy} onClick={loadMwanConfig}>Reload Saved Settings</Button><Button disabled={mwanConfigBusy || mwanApplyBusy || mwanInstallBusy || (mwanConfig.enabled && primaryWeightTotal === 0) || mwanConfig.isps.filter(isp => isp.enabled && isp.backup_only).length > 1} onClick={saveMwanConfig}>{mwanConfigBusy ? <Loader2 className="animate-spin mr-2" size={16} /> : null}Save ISP Settings</Button><Button disabled={mwanConfigBusy || mwanApplyBusy || mwanInstallBusy || (mwanConfig.enabled && primaryWeightTotal === 0) || mwanConfig.isps.filter(isp => isp.enabled && isp.backup_only).length > 1} onClick={applyMwanConfig}>{mwanApplyBusy ? <Loader2 className="animate-spin mr-2" size={16} /> : null}Apply Multi-ISP</Button></div>
            </div>
            <div className="border border-border p-6 rounded-xl flex flex-col gap-3">
                <div className="flex items-center justify-between gap-3">
                    <div>
                        <h2 className="text-lg font-semibold">OpenWrt Multi-ISP Routing Status</h2>
                        <p className="text-sm text-foreground/60">Read-only detection of the manually installed and configured OpenWrt mwan3 service.</p>
                    </div>
                    <div className="flex items-center gap-2">
                        {!mwanStatus?.installed && <Button size="sm" disabled={mwanInstallBusy} onClick={installMwanPackage}>{mwanInstallBusy ? <Loader2 className="animate-spin mr-2" size={16} /> : null}Install mwan3</Button>}<Button size="sm" variant="outline" onClick={refreshMwanStatus}>Refresh</Button>
                    </div>
                </div>
                {mwanStatus ? (
                    <>
                        <div className="flex flex-wrap gap-2 text-xs">
                            <span className={mwanStatus.installed ? "rounded-md bg-green-500/10 text-green-600 px-2 py-1" : "rounded-md bg-destructive/10 text-destructive px-2 py-1"}>{mwanStatus.installed ? "Package installed" : "Package missing"}</span>
                            <span className={mwanStatus.service_enabled ? "rounded-md bg-green-500/10 text-green-600 px-2 py-1" : "rounded-md bg-muted text-foreground/60 px-2 py-1"}>{mwanStatus.service_enabled ? "Startup enabled" : "Startup disabled"}</span>
                            <span className={mwanStatus.running ? "rounded-md bg-green-500/10 text-green-600 px-2 py-1" : "rounded-md bg-muted text-foreground/60 px-2 py-1"}>{mwanStatus.running ? "Routing active" : "Routing inactive"}</span>
                        </div>
                        <p className="text-sm text-foreground/70">{mwanStatus.message}</p>
                        {mwanStatus.interfaces_status && <pre className="max-h-40 overflow-auto rounded-md bg-muted p-3 text-xs whitespace-pre-wrap">{mwanStatus.interfaces_status}</pre>}
                    </>
                ) : <p className="text-sm text-foreground/60">Unable to read mwan3 status.</p>}
            </div>
            <div className="border border-border p-6 rounded-xl flex flex-col gap-4">
                <div className="flex items-start justify-between gap-4">
                    <div>
                        <h2 className="text-lg font-semibold">Installation Network</h2>
                        <p className="text-sm text-foreground/60">Read-only values detected directly from OpenWrt. Change network settings in LuCI, apply them there, then refresh here. LibreFi does not edit OpenWrt interfaces, DHCP, DNS, firewall, or LuCI configuration.</p>
                    </div>
                    <Button size="sm" variant="outline" disabled={loadingNetwork} onClick={refreshInstallationNetwork}>
                        {loadingNetwork ? <Loader2 className="animate-spin mr-2" size={16} /> : null}Refresh
                    </Button>
                </div>
                {installationNetwork?.apply_status && (
                    <div className={`rounded-md border p-3 text-sm ${installationNetwork.apply_status.status === "applied" ? "border-green-500/30 bg-green-500/5" : "border-destructive/30 bg-destructive/5"}`}>
                        <p className="font-medium">LibreFi runtime synchronization: {installationNetwork.apply_status.status === "applied" ? "Successful" : "Needs attention"}</p>
                        <p className="mt-1 text-foreground/70">{installationNetwork.apply_status.message}</p>
                        <p className="mt-1 text-xs text-foreground/50">Updated: {new Date(installationNetwork.apply_status.updated_at * 1000).toLocaleString()}</p>
                    </div>
                )}
                {!installationNetwork?.available && (
                    <p className="rounded-md border border-destructive/30 bg-destructive/5 p-3 text-sm">
                        {installationNetwork?.message || "OpenWrt network information has not been detected yet. Values will appear when LibreFi is running on the OpenWrt mini PC."}
                    </p>
                )}
                <div className="grid gap-3 sm:grid-cols-2">
                    <div className="rounded-md bg-muted p-3">
                        <p className="text-xs text-foreground/60">Customer interface</p>
                        <p className="font-medium">{installationNetwork?.available ? `${installationNetwork.customer_interface} (${installationNetwork.device})` : "Not detected"}</p>
                        <p className="mt-1 text-xs text-foreground/50">Edit in LuCI: Network → Interfaces → lan30. Change the interface device here.</p>
                    </div>
                    <div className="rounded-md bg-muted p-3">
                        <p className="text-xs text-foreground/60">Customer gateway/portal IP</p>
                        <p className="font-medium">{installationNetwork?.gateway || "Not detected"}</p>
                        <p className="mt-1 text-xs text-foreground/50">Edit in LuCI: Network → Interfaces → lan30 → IPv4 address. Save and apply, then select Refresh here.</p>
                    </div>
                    <div className="rounded-md bg-muted p-3">
                        <p className="text-xs text-foreground/60">Customer subnet mask</p>
                        <p className="font-medium">{installationNetwork?.netmask || "Not detected"}</p>
                        <p className="mt-1 text-xs text-foreground/50">Edit in LuCI: Network → Interfaces → lan30 → IPv4 netmask.</p>
                    </div>
                    <div className="rounded-md bg-muted p-3">
                        <p className="text-xs text-foreground/60">DNS listener port</p>
                        <p className="font-medium">{installationNetwork?.dns_port ?? "Not detected"}</p>
                        <p className="mt-1 text-xs text-foreground/50">Edit in LuCI: Network → DHCP and DNS → dnsmasq settings → DNS server port.</p>
                    </div>
                    <div className="rounded-md bg-muted p-3">
                        <p className="text-xs text-foreground/60">DHCP pool</p>
                        <p className="font-medium">{installationNetwork?.dhcp_start && installationNetwork?.dhcp_limit ? `Start offset ${installationNetwork.dhcp_start}, ${installationNetwork.dhcp_limit} addresses` : "Not detected"}</p>
                        <p className="mt-1 text-xs text-foreground/50">Edit in LuCI: Network → Interfaces → lan30 → DHCP Server → General Setup.</p>
                    </div>
                    <div className="rounded-md bg-muted p-3">
                        <p className="text-xs text-foreground/60">DNS advertised to customers</p>
                        <p className="font-medium">{installationNetwork?.dhcp_dns || "Not detected"}</p>
                        <p className="mt-1 text-xs text-foreground/50">Edit in LuCI: Network → Interfaces → lan30 → DHCP Server → Advanced Settings.</p>
                    </div>
                    <div className="rounded-md bg-muted p-3">
                        <p className="text-xs text-foreground/60">Upstream DNS servers</p>
                        <p className="font-medium break-words">{installationNetwork?.upstream_dns?.length ? installationNetwork.upstream_dns.join(", ") : "Not detected"}</p>
                        <p className="mt-1 text-xs text-foreground/50">Edit in LuCI: Network → DHCP and DNS → Forwards.</p>
                    </div>
                </div>
                <div className="flex flex-wrap items-center gap-3 text-sm">
                    {installationNetwork?.luci_url ? <a href={installationNetwork.luci_url} target="_blank" rel="noreferrer" className="text-primary underline underline-offset-4">Open OpenWrt LuCI</a> : <span className="text-foreground/50">LuCI link appears when the management interface is detected on OpenWrt.</span>}
                </div>
                <p className="text-xs text-foreground/50">Keep management on VLAN 1. Do not change it while connected through that interface. Configure the customer firewall zone, DNS allow rule, and captive-portal hostname overrides in LuCI as needed.</p>
            </div>
            <div className="border border-border p-6 rounded-xl flex flex-col gap-4">
                <div>
                    <h2 className="text-lg font-semibold">OpenWrt Network Interface Status</h2>
                    <p className="text-sm text-foreground/60">Read-only status of the manually configured OpenWrt logical interfaces. Expected layout: VLAN 10 = ISP 1, VLAN 20 = ISP 2, VLAN 30 = customer network. LibreFi does not create VLANs or configure switch ports; verify VLAN IDs and tagging in OpenWrt and on the managed switch.</p>
                </div>
                <div className="rounded-md border border-border p-3 text-sm space-y-1">
                    <p>Customer LAN and at least one WAN interface configured: <span className="font-medium">{coreVlanStatus?.configured ? "Yes" : "No"}</span></p>
                    {coreVlanStatus?.interfaces && (
                        <div className="grid gap-1 sm:grid-cols-3 pt-2">
                            {(["lan", "wan", "wan2"] as const).map(name => (
                                <div key={name} className="rounded bg-muted p-2">
                                    <p className="font-medium">{name.toUpperCase()}</p>
                                    <p className="text-xs text-foreground/60">{coreVlanStatus.interfaces?.[name]?.device || "Not active"}</p>
                                    <p className="text-xs">{coreVlanStatus.interfaces?.[name]?.up ? "Up" : "Down"}</p>
                                </div>
                            ))}
                        </div>
                    )}
                </div>
            </div>

            <div className="border border-border p-6 rounded-xl flex flex-col gap-4">
                <div>
                    <h2 className="text-lg font-semibold">Customer Session</h2>
                    <p className="text-sm text-foreground/60">LibreFi checks each customer's forwarded upload and download traffic. If neither direction shows traffic for the detection delay, the gateway marks the session disconnected. The separate grace period then continues counting down before preserving the balance. Idle or sleeping phones can still be mistaken for disconnected.</p>
                </div>
                <div className="grid gap-4 md:grid-cols-2">
                    <div className="space-y-1.5">
                        <Label>Traffic check interval (seconds)</Label>
                        <Input type="number" min={5} max={60} step={5} value={wifiDetectionIntervalSeconds} onChange={e => {
                            const next = Math.max(5, Math.min(60, Number(e.target.value) || 15));
                            setWifiDetectionIntervalSeconds(next);
                            setWifiDetectionTimeoutSeconds(current => Math.max(current, next * 2));
                        }} />
                        <p className="text-xs text-foreground/50">How often the gateway samples upload/download counters. Allowed: 5–60 seconds. Default: 15.</p>
                    </div>
                    <div className="space-y-1.5">
                        <Label>No-traffic detection delay (seconds)</Label>
                        <Input type="number" min={60} max={900} step={15} value={wifiDetectionTimeoutSeconds} onChange={e => setWifiDetectionTimeoutSeconds(Math.max(wifiDetectionIntervalSeconds * 2, Math.min(900, Number(e.target.value) || 120)))} />
                        <p className="text-xs text-foreground/50">No upload or download traffic for this long triggers a suspected disconnect. Allowed: at least twice the check interval, up to 900 seconds. Default: 120.</p>
                    </div>
                    <div className="space-y-1.5">
                        <Label>Wi-Fi disconnect grace period (seconds)</Label>
                        <Input type="number" min={420} max={3600} step={60} value={wifiGraceSeconds} onChange={e => setWifiGraceSeconds(Math.max(420, Math.min(3600, Number(e.target.value) || 420)))} />
                        <p className="text-xs text-foreground/50">This starts only after the detection delay. Allowed: 420–3600 seconds (7–60 minutes). Default: 420.</p>
                    </div>
                </div>
                <div className="flex justify-end"><Button disabled={loadingSessionSettings} onClick={saveSessionSettings}>{loadingSessionSettings ? <Loader2 className="animate-spin mr-2" size={16} /> : null}Save Session Settings</Button></div>
            </div>


            <div className="border border-border p-6 rounded-xl flex flex-col gap-4">
                <div>
                    <h2 className="text-lg font-semibold">Coin and Voucher Credit Validity</h2>
                    <p className="text-sm text-foreground/60">When enabled, each coin payment and voucher redemption has its own validity period based on the multiplier below, with a minimum of 1 day. Validity starts when the credit is added to the customer session. Credit expiring soonest is used first.</p>
                    <p className="text-xs text-foreground/50">The multiplier cannot be lower than 1.5x. Disabling validity clears existing credit deadlines and prevents new deadlines. This setting is off by default. Sales record retention is separate.</p>
                </div>
                <div className="max-w-sm space-y-1.5">
                    <Label>Credit validity multiplier (minimum 1.5x)</Label>
                    <Input type="number" min={1.5} step={0.1} value={creditValidityMultiplier} onChange={e => setCreditValidityMultiplier(Math.max(1.5, Number(e.target.value) || 1.5))} />
                </div>
                <div className="flex items-center justify-between gap-4">
                    <div><Label>Enable credit validity</Label><p className="text-xs text-foreground/50">{creditValidityEnabled ? "Enabled for new purchases" : "Disabled — coin and voucher credit does not expire by validity"}</p></div>
                    <Switch checked={creditValidityEnabled} onCheckedChange={setCreditValidityEnabled} />
                </div>
                <div className="flex justify-end"><Button disabled={loadingCreditValidity} onClick={saveCreditValidity}>{loadingCreditValidity ? <Loader2 className="animate-spin mr-2" size={16} /> : null}Save Credit Validity</Button></div>
            </div>

            <div className="border border-border p-6 rounded-xl flex flex-col gap-4">
                <div>
                    <h2 className="text-lg font-semibold">Quality of Service (QoS)</h2>
                    <p className="text-sm text-foreground/60">Set bandwidth limits per client. Set to 0 to disable.</p>
                </div>
                <div className="flex flex-col gap-4">
                    <div className="flex flex-col md:flex-row gap-4">
                        <div className="flex-1 space-y-1.5">
                            <Label>Per-User Download (Mbps)</Label>
                            <Input type="number" step="0.1" value={qos.download || ""} placeholder="0" onChange={(e) => setQos({ ...qos, download: parseFloat(e.target.value) || 0 })} />
                        </div>
                        <div className="flex-1 space-y-1.5">
                            <Label>Per-User Upload (Mbps)</Label>
                            <Input type="number" step="0.1" value={qos.upload || ""} placeholder="0" onChange={(e) => setQos({ ...qos, upload: parseFloat(e.target.value) || 0 })} />
                        </div>
                    </div>
                    <div className="flex flex-col md:flex-row gap-4">
                        <div className="flex-1 space-y-1.5">
                            <Label>Global Download Cap (Mbps)</Label>
                            <Input type="number" step="0.1" value={qos.global_download || ""} placeholder="0" onChange={(e) => setQos({ ...qos, global_download: parseFloat(e.target.value) || 0 })} />
                        </div>
                        <div className="flex-1 space-y-1.5">
                            <Label>Global Upload Cap (Mbps)</Label>
                            <Input type="number" step="0.1" value={qos.global_upload || ""} placeholder="0" onChange={(e) => setQos({ ...qos, global_upload: parseFloat(e.target.value) || 0 })} />
                        </div>
                    </div>
                </div>
                <div className="flex justify-end">
                    <Dialog>
                        <DialogTrigger render={
                            <Button disabled={loadingQos}>
                                {loadingQos ? <Loader2 className="animate-spin mr-2" size={16} /> : null}
                                Apply QoS
                            </Button>}></DialogTrigger>
                        <DialogContent>
                            <DialogHeader>
                                <DialogTitle>Apply QoS Settings?</DialogTitle>
                                <DialogDescription>
                                    This will immediately affect network bandwidth for connected users.
                                </DialogDescription>
                            </DialogHeader>
                            <DialogFooter>
                                <DialogClose render={<Button variant="outline">Cancel</Button>}></DialogClose>
                                <DialogClose render={<Button onClick={saveQos}>Apply</Button>}></DialogClose>
                            </DialogFooter>
                        </DialogContent>
                    </Dialog>
                </div>
            </div>

            <div className="border border-border p-6 rounded-xl flex flex-col gap-6 relative">
                <div>
                    <h2 className="text-lg font-semibold">WiFi Configuration</h2>
                    <p className="text-sm text-foreground/60">Configure your 2.4GHz and 5GHz access points. Leave password blank for an open network.</p>
                </div>

                {!wifi.supports_2g && !wifi.supports_5g ? (
                    <div className="bg-foreground/2 p-6 rounded-md grid place-items-center text-foreground/70 absolute h-full w-full top-0 left-0 backdrop-blur-lg">
                        <p>No WiFi interfaces detected on this device.</p>
                    </div>
                ) : (
                    <>
                        {wifi.supports_2g && (
                            <div className="flex flex-col gap-4 border-l-4 border-primary pl-4">
                                <h3 className="font-semibold text-md flex items-center justify-between">
                                    2.4GHz Network
                                    <div className="flex items-center gap-2">
                                        <Label className="text-xs">Enabled</Label>
                                        <Switch checked={!wifi.disabled_2g} onCheckedChange={(c) => setWifi({ ...wifi, disabled_2g: !c })} />
                                    </div>
                                </h3>
                                <div className="flex flex-col md:flex-row gap-4">
                                    <div className="flex-1 space-y-1.5">
                                        <Label>SSID (Name)</Label>
                                        <Input value={wifi.ssid_2g} onChange={(e) => setWifi({ ...wifi, ssid_2g: e.target.value })} disabled={wifi.disabled_2g} />
                                    </div>
                                    <div className="flex-1 space-y-1.5">
                                        <Label>Password (Key)</Label>
                                        <Input type="password" value={wifi.key_2g} onChange={(e) => setWifi({ ...wifi, key_2g: e.target.value })} disabled={wifi.disabled_2g} placeholder="Leave blank for none" />
                                    </div>
                                </div>
                            </div>
                        )}

                        {wifi.supports_5g && (
                            <div className="flex flex-col gap-4 border-l-4 border-primary pl-4">
                                <h3 className="font-semibold text-md flex items-center justify-between">
                                    5GHz Network
                                    <div className="flex items-center gap-2">
                                        <Label className="text-xs">Enabled</Label>
                                        <Switch checked={!wifi.disabled_5g} onCheckedChange={(c) => setWifi({ ...wifi, disabled_5g: !c })} />
                                    </div>
                                </h3>
                                <div className="flex flex-col md:flex-row gap-4">
                                    <div className="flex-1 space-y-1.5">
                                        <Label>SSID (Name)</Label>
                                        <Input value={wifi.ssid_5g} onChange={(e) => setWifi({ ...wifi, ssid_5g: e.target.value })} disabled={wifi.disabled_5g} />
                                    </div>
                                    <div className="flex-1 space-y-1.5">
                                        <Label>Password (Key)</Label>
                                        <Input type="password" value={wifi.key_5g} onChange={(e) => setWifi({ ...wifi, key_5g: e.target.value })} disabled={wifi.disabled_5g} placeholder="Leave blank for none" />
                                    </div>
                                </div>
                            </div>
                        )}

                        <div className="flex justify-end">
                            <Dialog>
                                <DialogTrigger render={
                                    <Button disabled={loadingWifi}>
                                        {loadingWifi ? <Loader2 className="animate-spin mr-2" size={16} /> : null}
                                        Save WiFi Settings
                                    </Button>
                                }>
                                </DialogTrigger>
                                <DialogContent>
                                    <DialogHeader>
                                        <DialogTitle>Save WiFi Settings?</DialogTitle>
                                        <DialogDescription>
                                            Are you sure you want to save these WiFi settings? The access point will restart and temporarily disconnect all users.
                                        </DialogDescription>
                                    </DialogHeader>
                                    <DialogFooter>
                                        <DialogClose render={<Button variant="outline">Cancel</Button>}> </DialogClose>
                                        <DialogClose render={<Button onClick={saveWifi}>Save</Button>}></DialogClose>
                                    </DialogFooter>
                                </DialogContent>
                            </Dialog>
                        </div>
                    </>
                )}
            </div>



            <div className="border border-border p-6 rounded-xl flex flex-col gap-4">
                <div>
                    <h2 className="text-lg font-semibold">Admin Password</h2>
                    <p className="text-sm text-foreground/60">Change the password used to access the admin panel. Other active admin sessions will be signed out.</p>
                </div>
                <div className="grid gap-3 md:grid-cols-3">
                    <div className="space-y-1.5"><Label>Current password</Label><Input type="password" autoComplete="current-password" value={currentAdminPassword} onChange={e => setCurrentAdminPassword(e.target.value)} /></div>
                    <div className="space-y-1.5"><Label>New password (12–128 characters)</Label><Input type="password" autoComplete="new-password" minLength={12} maxLength={128} value={newAdminPassword} onChange={e => setNewAdminPassword(e.target.value)} /></div>
                    <div className="space-y-1.5"><Label>Confirm new password</Label><Input type="password" autoComplete="new-password" minLength={12} maxLength={128} value={confirmAdminPassword} onChange={e => setConfirmAdminPassword(e.target.value)} /></div>
                </div>
                <div className="flex justify-end"><Button disabled={changingAdminPassword || !currentAdminPassword || !newAdminPassword || !confirmAdminPassword} onClick={changeAdminPassword}>{changingAdminPassword ? <Loader2 className="animate-spin mr-2" size={16} /> : null}Change Admin Password</Button></div>
            </div>
        </div>
    );
}