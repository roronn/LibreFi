import { useCallback, useEffect, useState } from "react";
import {
    Activity, Cpu, MemoryStick, HardDrive, Clock,
    Server, Wifi, RefreshCw, CheckCircle2, AlertTriangle
} from "lucide-react";
import { adminQuery } from "#lib/utils";

type Capacity = {
    total_bytes: number;
    used_bytes: number;
    available_bytes: number;
    used_pct: number;
};

type HealthReport = {
    ok: boolean;
    sampled_at: number;
    server_status: string;
    app_uptime_seconds: number;
    system_uptime_seconds: number | null;
    cpu_used_pct: number | null;
    ram: Capacity | null;
    storage: Capacity | null;
    database_status: string;
    network: {
        wan_interface: string | null;
        wan_link: string;
        internet_reachable: boolean;
    };
};

function formatBytes(bytes?: number | null) {
    if (bytes == null) return "Unavailable";
    const units = ["B", "KB", "MB", "GB", "TB"];
    let value = bytes;
    let unit = 0;
    while (value >= 1024 && unit < units.length - 1) {
        value /= 1024;
        unit++;
    }
    return `${value.toFixed(unit >= 2 ? 2 : 0)} ${units[unit]}`;
}

function formatUptime(seconds?: number | null) {
    if (seconds == null) return "Unavailable";
    const days = Math.floor(seconds / 86400);
    const hours = Math.floor((seconds % 86400) / 3600);
    const minutes = Math.floor((seconds % 3600) / 60);
    return [days ? `${days}d` : "", hours ? `${hours}h` : "", `${minutes}m`]
        .filter(Boolean).join(" ");
}

function StatusLine({ label, value, good }: { label: string; value: string; good: boolean }) {
    return (
        <div className="flex items-center justify-between gap-3 py-3 border-b border-border last:border-0">
            <span className="text-sm text-muted-foreground">{label}</span>
            <span className={`inline-flex items-center gap-2 text-sm font-medium ${good ? "text-emerald-600" : "text-amber-600"}`}>
                {good ? <CheckCircle2 size={16} /> : <AlertTriangle size={16} />}
                {value}
            </span>
        </div>
    );
}

function MetricCard({ title, icon: Icon, metric, detail }: {
    title: string;
    icon: typeof Cpu;
    metric: string;
    detail: string;
}) {
    return (
        <section className="rounded-2xl border border-border bg-card p-5 min-w-0">
            <div className="flex items-center gap-3 text-muted-foreground">
                <Icon size={20} />
                <h2 className="text-sm font-medium">{title}</h2>
            </div>
            <p className="text-3xl font-semibold mt-4">{metric}</p>
            <p className="text-xs text-muted-foreground mt-1">{detail}</p>
        </section>
    );
}

export default function AdminSystemHealth() {
    const [report, setReport] = useState<HealthReport | null>(null);
    const [error, setError] = useState("");
    const [loading, setLoading] = useState(false);

    const refresh = useCallback(async () => {
        setLoading(true);
        try {
            const response = await fetch(
                "/api/admin/system-health?payload=" + encodeURIComponent(adminQuery({ id: 1 })),
                { cache: "no-store" }
            );
            const data = await response.json();
            if (!response.ok) throw new Error(data.error || "Unable to load system health.");
            setReport(data);
            setError("");
        } catch (err) {
            setError(err instanceof Error ? err.message : "Unable to load system health.");
        } finally {
            setLoading(false);
        }
    }, []);

    useEffect(() => {
        refresh();
        const timer = window.setInterval(refresh, 30000);
        return () => window.clearInterval(timer);
    }, [refresh]);

    const resourceWarning = !!report && (
        (report.cpu_used_pct != null && report.cpu_used_pct > 90) ||
        (report.ram != null && report.ram.used_pct > 90) ||
        (report.storage != null && report.storage.used_pct > 85)
    );
    const overallGood = !!report &&
        report.server_status === "online" &&
        report.database_status === "available" &&
        report.network.internet_reachable &&
        !resourceWarning;

    const capacityDetail = (value: Capacity | null) => value
        ? `${formatBytes(value.used_bytes)} used of ${formatBytes(value.total_bytes)} · ${formatBytes(value.available_bytes)} free`
        : "Metrics unavailable on this platform";

    return (
        <div className="p-4 pt-0 pb-24 flex flex-col gap-4">
            <section className="rounded-2xl border border-border bg-card p-5">
                <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="flex items-center gap-3">
                        <div className="rounded-xl bg-primary/10 p-3 text-primary"><Activity size={22} /></div>
                        <div>
                            <h2 className="font-semibold">System overview</h2>
                            <p className="text-xs text-muted-foreground">Lightweight device and service checks</p>
                        </div>
                    </div>
                    <button onClick={refresh} disabled={loading} className="inline-flex items-center gap-2 rounded-lg border border-border px-3 py-2 text-sm hover:bg-muted disabled:opacity-50">
                        <RefreshCw size={15} className={loading ? "animate-spin" : ""} />
                        Refresh
                    </button>
                </div>
                {error ? <p role="alert" className="mt-4 text-sm text-destructive">{error}</p> : (
                    <div className="mt-4 flex items-center gap-2 text-sm">
                        {report ? (overallGood
                            ? <CheckCircle2 className="text-emerald-600" size={18} />
                            : <AlertTriangle className="text-amber-600" size={18} />) : null}
                        <span className="font-medium">{report ? (overallGood ? "Core services operational" : "One or more checks need attention") : "Loading system status..."}</span>
                    </div>
                )}
                {report && <p className="mt-2 text-xs text-muted-foreground">Last checked: {new Date(report.sampled_at * 1000).toLocaleString()} · Refreshes every 30 seconds</p>}
            </section>

            <div className="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-3 gap-3">
                <MetricCard title="CPU usage" icon={Cpu}
                    metric={report && report.cpu_used_pct != null ? `${report.cpu_used_pct.toFixed(1)}%` : "Sampling..."}
                    detail="Recent processor utilization" />
                <MetricCard title="RAM usage" icon={MemoryStick}
                    metric={report?.ram ? `${report.ram.used_pct.toFixed(1)}%` : "Unavailable"}
                    detail={capacityDetail(report?.ram ?? null)} />
                <MetricCard title="Storage usage" icon={HardDrive}
                    metric={report?.storage ? `${report.storage.used_pct.toFixed(1)}%` : "Unavailable"}
                    detail={capacityDetail(report?.storage ?? null)} />
                <MetricCard title="LibreFi uptime" icon={Server}
                    metric={formatUptime(report?.app_uptime_seconds)}
                    detail="Time since LibreFi started" />
                <MetricCard title="Device uptime" icon={Clock}
                    metric={formatUptime(report?.system_uptime_seconds)}
                    detail="Time since the operating system booted" />
                <MetricCard title="WAN interface" icon={Wifi}
                    metric={report?.network.wan_interface ?? "Not detected"}
                    detail={report?.network.wan_link === "up" || report?.network.wan_link === "route_available"
                        ? "Default route interface is available"
                        : `Link status: ${report?.network.wan_link ?? "checking"}`} />
            </div>

            <section className="rounded-2xl border border-border bg-card p-5">
                <h2 className="font-semibold mb-1">Service and connectivity checks</h2>
                <p className="text-xs text-muted-foreground mb-2">WAN internet test uses a short TCP connection check.</p>
                <StatusLine label="LibreFi HTTP server" value={report?.server_status === "online" ? "Online" : "Checking"} good={report?.server_status === "online"} />
                <StatusLine label="Database" value={report?.database_status ?? "Checking"} good={report?.database_status === "available"} />
                <StatusLine label="WAN link / default route" value={report?.network.wan_link ?? "Checking"} good={report?.network.wan_link === "up" || report?.network.wan_link === "route_available"} />
                <StatusLine label="CPU load" value={report?.cpu_used_pct == null ? "Sampling" : `${report.cpu_used_pct.toFixed(1)}%`} good={report?.cpu_used_pct == null || report.cpu_used_pct <= 90} />
                <StatusLine label="RAM pressure" value={report?.ram ? `${report.ram.used_pct.toFixed(1)}%` : "Unavailable"} good={!report?.ram || report.ram.used_pct <= 90} />
                <StatusLine label="Storage pressure" value={report?.storage ? `${report.storage.used_pct.toFixed(1)}%` : "Unavailable"} good={!report?.storage || report.storage.used_pct <= 85} />
                <StatusLine label="Internet reachability" value={report ? (report.network.internet_reachable ? "Reachable" : "Not reachable") : "Checking"} good={!!report?.network.internet_reachable} />
            </section>
        </div>
    );
}
