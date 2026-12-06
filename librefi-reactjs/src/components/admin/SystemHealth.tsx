import { useCallback, useEffect, useRef, useState } from "react";
import {
    Activity, Cpu, MemoryStick, HardDrive, Clock,
    Server, Wifi, RefreshCw, CheckCircle2, AlertTriangle, Info, CircleAlert, ShieldAlert
} from "lucide-react";
import { adminQuery } from "#lib/utils";

type Capacity = {
    total_bytes: number;
    used_bytes: number;
    available_bytes: number;
    used_pct: number;
};

type TelemetryPoint = {
    sampled_at: number;
    cpu_used_pct: number | null;
    ram_used_pct: number | null;
    storage_used_pct: number | null;
};

type TelemetryReport = {
    ok: boolean;
    start: number;
    end: number;
    retention_days: number;
    sample_interval_seconds: number;
    points: TelemetryPoint[];
};

type SystemLogEntry = { timestamp: number; severity: "Info" | "Warning" | "Error" | "Critical"; category: string; event: string; component: string; result: string; message: string; context?: string | null; };
type SystemLogsReport = { ok: boolean; entries: SystemLogEntry[] };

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

function toLocalDateTimeInput(date: Date) {
    const local = new Date(date.getTime() - date.getTimezoneOffset() * 60000);
    return local.toISOString().slice(0, 16);
}

function telemetryLine(points: TelemetryPoint[], field: "cpu_used_pct" | "ram_used_pct" | "storage_used_pct", start: number, end: number) {
    const left = 64, right = 980, top = 18, bottom = 250;
    const span = Math.max(1, end - start);
    return points.filter(point => point[field] != null).map(point => {
        const x = left + ((point.sampled_at - start) / span) * (right - left);
        const value = Math.max(0, Math.min(100, Number(point[field])));
        const y = bottom - (value / 100) * (bottom - top);
        return `${x.toFixed(1)},${y.toFixed(1)}`;
    }).join(" ");
}

function telemetryTimeTicks(start: number, end: number) {
    const hour = 60 * 60;
    const durationHours = Math.max(1, (end - start) / hour);
    // Keep the axis readable for long date ranges while retaining hourly divisions
    // for the usual 12-hour view.
    const stepHours = Math.max(1, Math.ceil(durationHours / 12));
    const step = stepHours * hour;
    const ticks: number[] = [];
    for (let value = start; value < end; value += step) ticks.push(value);
    if (ticks[ticks.length - 1] !== end) ticks.push(end);
    return ticks;
}

function formatTelemetryTick(timestamp: number, rangeSeconds: number) {
    const date = new Date(timestamp * 1000);
    return rangeSeconds <= 24 * 60 * 60
        ? date.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })
        : date.toLocaleString([], { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
}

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
    const [telemetry, setTelemetry] = useState<TelemetryReport | null>(null);
    const [telemetryLoading, setTelemetryLoading] = useState(false);
    const [telemetryError, setTelemetryError] = useState("");
    const [systemLogs, setSystemLogs] = useState<SystemLogEntry[]>([]);
    const [systemLogsLoading, setSystemLogsLoading] = useState(false);
    const [systemLogsError, setSystemLogsError] = useState("");
    const [expandedSystemLog, setExpandedSystemLog] = useState<string | null>(null);
    const [logSearch, setLogSearch] = useState("");
    const logSearchRef = useRef("");
    const [rangeStart, setRangeStart] = useState(() => toLocalDateTimeInput(new Date(Date.now() - 12 * 60 * 60 * 1000)));
    const [rangeEnd, setRangeEnd] = useState(() => toLocalDateTimeInput(new Date()));
    const [appliedRange, setAppliedRange] = useState(() => ({ start: rangeStart, end: rangeEnd }));
    const initialTelemetryRange = useRef({ start: rangeStart, end: rangeEnd });

    const fetchTelemetry = useCallback(async (startValue: string, endValue: string) => {
        const startMs = new Date(startValue).getTime();
        const endMs = new Date(endValue).getTime();
        if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || startMs > endMs) {
            setTelemetryError("Choose a valid date/time range. Start must be before end.");
            return;
        }
        setTelemetryLoading(true);
        setTelemetryError("");
        try {
            const payload = encodeURIComponent(adminQuery({
                id: 1,
                start: Math.floor(startMs / 1000),
                end: Math.floor(endMs / 1000),
            }));
            const response = await fetch(`/api/admin/system-health/telemetry?payload=${payload}`, { cache: "no-store" });
            const data = await response.json() as TelemetryReport & { error?: string };
            if (!response.ok) {
                if (response.status === 401 || response.status === 403) {
                    window.location.href = "/admin";
                    return;
                }
                throw new Error(data.error || "Unable to load telemetry history.");
            }
            setTelemetry(data);
        } catch (err) {
            setTelemetryError(err instanceof Error ? err.message : "Unable to load telemetry history.");
        } finally {
            setTelemetryLoading(false);
        }
    }, []);

    const refreshSystemLogs = useCallback(async (startValue: string, endValue: string) => {
        const startMs = new Date(startValue).getTime();
        const endMs = new Date(endValue).getTime();
        if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || startMs > endMs) return;
        setSystemLogsLoading(true);
        setSystemLogsError("");
        try {
            const payload = encodeURIComponent(adminQuery({
                id: 1,
                start: Math.floor(startMs / 1000),
                end: Math.floor(endMs / 1000),
                limit: 200,
                search: logSearchRef.current.trim() || undefined,
            }));
            const response = await fetch("/api/admin/system-logs?payload=" + payload, { cache: "no-store" });
            const data = await response.json() as SystemLogsReport & { error?: string };
            if (!response.ok) {
                if (response.status === 401 || response.status === 403) {
                    window.location.href = "/admin";
                    return;
                }
                throw new Error(data.error || "Unable to load system event history.");
            }
            setSystemLogs(data.entries);
        } catch (err) {
            setSystemLogsError(err instanceof Error ? err.message : "Unable to load system event history.");
        } finally {
            setSystemLogsLoading(false);
        }
    }, []);

    const loadLatestTwelveHours = () => {
        const end = new Date();
        const start = new Date(end.getTime() - 12 * 60 * 60 * 1000);
        const startValue = toLocalDateTimeInput(start);
        const endValue = toLocalDateTimeInput(end);
        setRangeStart(startValue);
        setRangeEnd(endValue);
        setAppliedRange({ start: startValue, end: endValue });
        fetchTelemetry(startValue, endValue);
        refreshSystemLogs(startValue, endValue);
    };

    const applySelectedRange = () => {
        setAppliedRange({ start: rangeStart, end: rangeEnd });
        fetchTelemetry(rangeStart, rangeEnd);
        refreshSystemLogs(rangeStart, rangeEnd);
    };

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
    }, [refresh, refreshSystemLogs]);

    useEffect(() => {
        const { start, end } = initialTelemetryRange.current;
        fetchTelemetry(start, end);
        refreshSystemLogs(start, end);
    }, [fetchTelemetry, refreshSystemLogs]);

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
                <div className="flex flex-wrap items-start justify-between gap-3">
                    <div>
                        <h2 className="font-semibold">System resource history</h2>
                        <p className="mt-1 text-xs text-muted-foreground">CPU, RAM, and storage · one sample per minute · last 120 days retained</p>
                    </div>
                    <button type="button" onClick={applySelectedRange} disabled={telemetryLoading || systemLogsLoading} className="inline-flex items-center gap-2 rounded-lg border border-border px-3 py-2 text-sm hover:bg-muted disabled:opacity-50">
                        <RefreshCw size={15} className={telemetryLoading ? "animate-spin" : ""} />
                        Refresh graph
                    </button>
                </div>
                <form className="mt-4 grid grid-cols-1 gap-3 sm:grid-cols-[1fr_1fr_auto_auto] sm:items-end" onSubmit={event => { event.preventDefault(); applySelectedRange(); }}>
                    <label className="flex flex-col gap-1 text-xs text-muted-foreground">
                        Start date & time
                        <input type="datetime-local" value={rangeStart} max={rangeEnd} onChange={event => setRangeStart(event.target.value)} className="min-w-0 rounded-lg border border-border bg-background px-3 py-2 text-sm text-foreground" />
                    </label>
                    <label className="flex flex-col gap-1 text-xs text-muted-foreground">
                        End date & time
                        <input type="datetime-local" value={rangeEnd} min={rangeStart} onChange={event => setRangeEnd(event.target.value)} className="min-w-0 rounded-lg border border-border bg-background px-3 py-2 text-sm text-foreground" />
                    </label>
                    <button type="submit" disabled={telemetryLoading} className="rounded-lg bg-primary px-4 py-2 text-sm font-medium text-primary-foreground disabled:opacity-50">Apply range</button>
                    <button type="button" onClick={loadLatestTwelveHours} disabled={telemetryLoading} className="rounded-lg border border-border px-4 py-2 text-sm hover:bg-muted disabled:opacity-50">Latest 12 hours</button>
                </form>
                {telemetryError && <p role="alert" className="mt-3 text-sm text-destructive">{telemetryError}</p>}
                <div className="mt-4 flex flex-wrap items-center gap-x-5 gap-y-2 text-xs">
                    <span className="inline-flex items-center gap-2"><span className="h-0.5 w-5 bg-blue-500" />CPU</span>
                    <span className="inline-flex items-center gap-2"><span className="h-0.5 w-5 bg-emerald-500" />RAM</span>
                    <span className="inline-flex items-center gap-2"><span className="h-0.5 w-5 bg-amber-500" />Storage</span>
                </div>
                <div className="mt-3 w-full overflow-hidden">
                    <svg viewBox="0 0 1000 290" role="img" aria-label="Combined CPU, RAM, and storage usage line graph" className="h-auto w-full">
                        {[0, 25, 50, 75, 100].map(value => {
                            const y = 250 - (value / 100) * 232;
                            return <g key={value}>
                                <line x1="64" x2="980" y1={y} y2={y} stroke="currentColor" opacity="0.14" strokeDasharray="4 5" />
                                <text x="52" y={y + 4} textAnchor="end" fontSize="12" fill="currentColor" opacity="0.65">{value}%</text>
                            </g>;
                        })}
                        {telemetry?.points.length ? <>
                            <polyline points={telemetryLine(telemetry.points, "cpu_used_pct", telemetry.start, telemetry.end)} fill="none" stroke="#3b82f6" strokeWidth="2.5" strokeLinejoin="round" strokeLinecap="round" />
                            <polyline points={telemetryLine(telemetry.points, "ram_used_pct", telemetry.start, telemetry.end)} fill="none" stroke="#10b981" strokeWidth="2.5" strokeLinejoin="round" strokeLinecap="round" />
                            <polyline points={telemetryLine(telemetry.points, "storage_used_pct", telemetry.start, telemetry.end)} fill="none" stroke="#f59e0b" strokeWidth="2.5" strokeLinejoin="round" strokeLinecap="round" />
                        </> : null}
                        {telemetry && telemetry.end >= telemetry.start ? telemetryTimeTicks(telemetry.start, telemetry.end).map((tick, index, ticks) => {
                            const x = 64 + ((tick - telemetry.start) / Math.max(1, telemetry.end - telemetry.start)) * 916;
                            const isFirst = index === 0;
                            const isLast = index === ticks.length - 1;
                            return <g key={tick}>
                                <line x1={x} x2={x} y1="18" y2="250" stroke="currentColor" opacity="0.10" strokeDasharray="3 5" />
                                <line x1={x} x2={x} y1="250" y2="255" stroke="currentColor" opacity="0.45" />
                                <text x={x} y="278" textAnchor={isFirst ? "start" : isLast ? "end" : "middle"} fontSize="11" fill="currentColor" opacity="0.7">
                                    {formatTelemetryTick(tick, telemetry.end - telemetry.start)}
                                </text>
                            </g>;
                        }) : <>
                            <text x="64" y="278" fontSize="12" fill="currentColor" opacity="0.65">Start</text>
                            <text x="980" y="278" textAnchor="end" fontSize="12" fill="currentColor" opacity="0.65">End</text>
                        </>}
                    </svg>
                </div>
                <div className="mt-2 flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
                    <span>{telemetryLoading ? "Loading selected history…" : telemetry ? `${telemetry.points.length.toLocaleString()} plotted samples` : "No telemetry loaded"}</span>
                    <span>Usage scale: 0–100%</span>
                </div>
                {telemetry && telemetry.points.length === 0 && <p className="mt-3 text-center text-sm text-muted-foreground">No telemetry samples are available for this date/time range.</p>}
                <p className="mt-2 text-[11px] text-muted-foreground">Historical records are kept for 120 days. Older records are removed during collection or startup.</p>
            </section>

            <section className="rounded-2xl border border-border bg-card p-5">
                <div className="flex flex-wrap items-center justify-between gap-3">
                    <div>
                        <h2 className="font-semibold">System event history</h2>
                        <p className="mt-1 text-xs text-muted-foreground">Latest events · newest first · 120-day retention</p>
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                        <input type="search" value={logSearch} onChange={event => { logSearchRef.current = event.target.value; setLogSearch(event.target.value); }} placeholder="Search message or paste Session ID" aria-label="Search system events, including session ID" className="min-w-[220px] rounded-lg border border-border bg-background px-3 py-2 text-sm text-foreground" />
                        <button type="button" onClick={() => refreshSystemLogs(appliedRange.start, appliedRange.end)} disabled={systemLogsLoading} className="inline-flex items-center gap-2 rounded-lg border border-border px-3 py-2 text-sm hover:bg-muted disabled:opacity-50">
                            <RefreshCw size={15} className={systemLogsLoading ? "animate-spin" : ""} />
                            Refresh
                        </button>
                    </div>
                </div>
                {systemLogsError ? <p role="alert" className="mt-3 text-sm text-destructive">{systemLogsError}</p> : (
                    <div className="mt-4 max-h-[680px] overflow-y-auto overscroll-contain rounded-xl border border-border">
                        {systemLogs.length === 0 && !systemLogsLoading ? (
                            <p className="p-5 text-center text-sm text-muted-foreground">No system events recorded yet.</p>
                        ) : systemLogs.map((entry, index) => {
                            const Icon = entry.severity === "Critical" ? ShieldAlert
                                : entry.severity === "Error" ? CircleAlert
                                : entry.severity === "Warning" ? AlertTriangle : Info;
                            const severityColor = entry.severity === "Critical" || entry.severity === "Error"
                                ? "text-destructive" : entry.severity === "Warning" ? "text-amber-600" : "text-muted-foreground";
                            const logKey = entry.timestamp + entry.event + index;
                            const contextValue = (key: string) => entry.context?.match(new RegExp(`(?:^|;\\s*)${key}=([^;]+)`))?.[1];
                            const voucherReference = contextValue("voucher_ref");
                            const voucherRecordReference = contextValue("voucher_record_ref");
                            const voucherCodeMasked = contextValue("voucher_code_masked");
                            const voucherDurationSeconds = contextValue("voucher_duration_seconds");
                            const voucherPrice = contextValue("voucher_price");
                            const sessionId = contextValue("session_id");
                            const hasVoucherDetails = !!(voucherRecordReference || voucherCodeMasked || voucherDurationSeconds || voucherPrice || sessionId || voucherReference);
                            const expanded = expandedSystemLog === logKey;
                            return <article key={logKey} className="border-b border-border p-3 last:border-0">
                                <div className="flex items-start gap-3">
                                    <Icon size={18} className={severityColor + " mt-0.5 shrink-0"} />
                                    <div className="min-w-0 flex-1">
                                        <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                                            <span className="text-sm font-semibold">{entry.event}</span>
                                            <span className="text-xs text-muted-foreground">{entry.severity} · {entry.category}</span>
                                        </div>
                                        <p className="mt-1 break-words text-sm">
                                            {entry.message}
                                            {voucherCodeMasked && <span className="ml-2 text-xs text-muted-foreground">Voucher code: <span className="font-mono font-semibold text-foreground">{voucherCodeMasked}</span></span>}
                                            {hasVoucherDetails && <button type="button" aria-expanded={expanded} onClick={() => setExpandedSystemLog(current => current === logKey ? null : logKey)} className="ml-2 font-semibold text-primary underline underline-offset-2" title="View voucher and session details">Details</button>}
                                        </p>
                                        <p className="mt-1 break-words text-xs text-muted-foreground">{new Date(entry.timestamp * 1000).toLocaleString()} · {entry.component} · {entry.result}</p>
                                        {expanded && <div className="mt-3 rounded-lg border border-border bg-muted/40 p-3 text-xs">
                                            <p className="font-semibold">Full event details</p>
                                            <p className="mt-1">Event: {entry.event}</p>
                                            <p>Severity: {entry.severity}</p>
                                            <p>Category: {entry.category}</p>
                                            <p>Time: {new Date(entry.timestamp * 1000).toLocaleString()}</p>
                                            <p>Component: {entry.component}</p>
                                            <p>Result: {entry.result}</p>
                                            {voucherRecordReference && <><p className="mt-2 font-semibold">Voucher reference</p><p className="break-all">{voucherRecordReference}</p></>}
                                            {voucherCodeMasked && <><p className="mt-2 font-semibold">Voucher code</p><p className="font-mono">{voucherCodeMasked}</p></>}
                                            {voucherDurationSeconds && <><p className="mt-2 font-semibold">Voucher duration</p><p>{Number(voucherDurationSeconds) >= 3600 && Number(voucherDurationSeconds) % 3600 === 0 ? `${Number(voucherDurationSeconds) / 3600} hour${Number(voucherDurationSeconds) / 3600 === 1 ? "" : "s"}` : Number(voucherDurationSeconds) >= 60 && Number(voucherDurationSeconds) % 60 === 0 ? `${Number(voucherDurationSeconds) / 60} minutes` : `${voucherDurationSeconds} seconds`}</p></>}
                                            {voucherPrice && <><p className="mt-2 font-semibold">Voucher price</p><p>₱{voucherPrice}</p></>}
                                            {sessionId && <><p className="mt-2 font-semibold">Session ID</p><p className="break-all">{sessionId}</p></>}
                                            {voucherReference && <><p className="mt-2 font-semibold">Session voucher reference</p><p className="break-all">{voucherReference}</p></>}
                                            <p className="mt-2 font-semibold">Context</p>
                                            <pre className="mt-1 whitespace-pre-wrap break-all font-sans">{entry.context || "No additional context recorded."}</pre>
                                        </div>}
                                    </div>
                                </div>
                            </article>;
                        })}
                    </div>
                )}
                <p className="mt-2 text-xs text-muted-foreground">Showing the latest events. Scroll within this panel to view older entries.</p>
            </section>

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
