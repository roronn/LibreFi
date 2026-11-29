import { useCallback, useEffect, useState } from "react";
import { CalendarDays, Coins, RefreshCw, Wifi, WifiOff } from "lucide-react";
import { adminQuery } from "#lib/utils";
import { Button } from "../ui/button";

type Period = "month" | "week";

interface SalesTotals {
    selected_period: number;
    today: number;
    week: number;
    month: number;
    coin_selected_period: number;
    voucher_selected_period: number;
    coin_today: number;
    voucher_today: number;
}

interface DailyTotal {
    date: string;
    coin: number;
    voucher: number;
    total: number;
}

interface VendoTotal {
    vendo_id: string;
    name: string;
    enabled: boolean;
    online: boolean;
    coin_sales: number;
    transactions: number;
    total_sales: number;
}

interface SalesTransaction {
    transaction_id: string;
    date_time: string;
    source: "coin" | "voucher";
    vendo_name: string;
    amount: number;
    status: string;
}

interface SalesReport {
    ok: boolean;
    period: Period;
    currency: string;
    totals: SalesTotals;
    daily_sales: DailyTotal[];
    per_vendo: VendoTotal[];
    highest_earning_vendo: { vendo_id: string; name: string; sales: number } | null;
    transactions: SalesTransaction[];
    transaction_limit: number;
}

const money = (value: number) => "₱" + (Number(value) || 0).toLocaleString("en-PH", { minimumFractionDigits: 2, maximumFractionDigits: 2 });

function AdminSalesMonitoring() {
    const [period, setPeriod] = useState<Period>("month");
    const [report, setReport] = useState<SalesReport | null>(null);
    const [loading, setLoading] = useState(true);
    const [error, setError] = useState("");

    const loadReport = useCallback(async () => {
        setLoading(true);
        setError("");
        try {
            const payload = encodeURIComponent(adminQuery({ id: 1 }));
            const response = await fetch(`/api/admin/sales-monitoring?period=${period}&payload=${payload}`);
            if (!response.ok) {
                if (response.status === 401 || response.status === 403) {
                    window.location.href = "/admin";
                    return;
                }
                throw new Error("Unable to load sales report.");
            }
            const data = await response.json() as SalesReport;
            if (!data.ok) throw new Error("The sales report could not be generated.");
            setReport(data);
        } catch (err) {
            setError(err instanceof Error ? err.message : "Unable to load sales report.");
        } finally {
            setLoading(false);
        }
    }, [period]);

    useEffect(() => {
        loadReport();
        const timer = window.setInterval(loadReport, 60000);
        return () => window.clearInterval(timer);
    }, [loadReport]);

    return (
        <div className="p-4 pt-0 flex flex-col gap-5 pb-24">
            <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-center gap-2 text-sm text-muted-foreground">
                    <CalendarDays size={17} />
                    <span>Sales reporting period</span>
                </div>
                <div className="flex items-center gap-2">
                    <div className="flex rounded-full border border-border p-1">
                        <button onClick={() => setPeriod("month")} className={`rounded-full px-4 py-2 text-sm ${period === "month" ? "bg-primary text-primary-foreground" : "text-muted-foreground"}`}>Monthly</button>
                        <button onClick={() => setPeriod("week")} className={`rounded-full px-4 py-2 text-sm ${period === "week" ? "bg-primary text-primary-foreground" : "text-muted-foreground"}`}>Weekly</button>
                    </div>
                    <Button size="icon" variant="outline" onClick={loadReport} disabled={loading} aria-label="Refresh sales report">
                        <RefreshCw size={16} className={loading ? "animate-spin" : ""} />
                    </Button>
                </div>
            </div>

            {error && <div className="rounded-xl border border-destructive/30 p-4 text-sm text-destructive">{error}</div>}

            {report && <>
                <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                    <div className="rounded-2xl border border-border p-5">
                        <p className="text-sm text-muted-foreground">Total sales · {period === "month" ? "This month" : "This week"}</p>
                        <p className="mt-2 text-3xl font-bold">{money(report.totals.selected_period)}</p>
                        <p className="mt-2 text-xs text-muted-foreground">Coins + first-time voucher redemptions</p>
                    </div>
                    <div className="rounded-2xl border border-border p-5">
                        <p className="text-sm text-muted-foreground">Today's sales</p>
                        <p className="mt-2 text-3xl font-bold">{money(report.totals.today)}</p>
                        <p className="mt-2 text-xs text-muted-foreground">Coin: {money(report.totals.coin_today)} · Voucher: {money(report.totals.voucher_today)}</p>
                    </div>
                    <div className="rounded-2xl border border-border p-5">
                        <p className="text-sm text-muted-foreground">Selected-period breakdown</p>
                        <p className="mt-2 text-lg font-semibold">Coins: {money(report.totals.coin_selected_period)}</p>
                        <p className="mt-1 text-lg font-semibold">Vouchers: {money(report.totals.voucher_selected_period)}</p>
                    </div>
                </div>

                <section className="rounded-2xl border border-border overflow-hidden">
                    <div className="p-4 border-b border-border flex items-center justify-between">
                        <div><h2 className="font-semibold">Sales per vendo</h2><p className="text-xs text-muted-foreground mt-1">Coin payments are attributed to the receiving vendo.</p></div>
                        {report.highest_earning_vendo && <div className="text-right text-xs"><p className="text-muted-foreground">Top earning</p><p className="font-semibold">{report.highest_earning_vendo.name}</p></div>}
                    </div>
                    <div className="overflow-x-auto">
                        <table className="w-full text-sm">
                            <thead className="text-muted-foreground bg-foreground/[0.02]"><tr><th className="p-3 text-left font-medium">Vendo</th><th className="p-3 text-left font-medium">Connection</th><th className="p-3 text-right font-medium">Transactions</th><th className="p-3 text-right font-medium">Coin sales</th></tr></thead>
                            <tbody>
                                {report.per_vendo.length ? report.per_vendo.map(vendo => <tr key={vendo.vendo_id} className="border-t border-border">
                                    <td className="p-3"><p className="font-medium">{vendo.name}</p><p className="text-xs text-muted-foreground">{vendo.enabled ? "Enabled" : "Disabled"}</p></td>
                                    <td className="p-3"><span className={`inline-flex items-center gap-1 ${vendo.online ? "text-emerald-600" : "text-muted-foreground"}`}>{vendo.online ? <Wifi size={14} /> : <WifiOff size={14} />}{vendo.online ? "Online" : "Offline"}</span></td>
                                    <td className="p-3 text-right tabular-nums">{vendo.transactions}</td>
                                    <td className="p-3 text-right font-medium tabular-nums">{money(vendo.coin_sales)}</td>
                                </tr>) : <tr><td colSpan={4} className="p-6 text-center text-muted-foreground">No vendos registered.</td></tr>}
                            </tbody>
                        </table>
                    </div>
                </section>

                <section className="rounded-2xl border border-border overflow-hidden">
                    <div className="p-4 border-b border-border"><h2 className="font-semibold">{period === "month" ? "Monthly" : "Weekly"} sales histogram</h2><p className="text-xs text-muted-foreground mt-1">Daily revenue · coins and first-time voucher redemptions combined.</p></div>
                    <div className="p-4">
                        {report.daily_sales.length ? (() => {
                            const maxSales = Math.max(1, ...report.daily_sales.map(day => day.total));
                            return <div className="overflow-x-auto">
                                <div className="flex h-44 min-w-full items-end gap-1 border-b border-border pb-2" style={{ minWidth: period === "month" ? "620px" : "100%" }}>
                                    {report.daily_sales.map(day => {
                                        const height = day.total > 0 ? Math.max(3, (day.total / maxSales) * 100) : 0;
                                        const label = period === "month" ? day.date.slice(-2) : new Date(day.date + "T00:00:00").toLocaleDateString("en-PH", { weekday: "short" });
                                        return <div key={day.date} className="flex h-full min-w-0 flex-1 flex-col items-center justify-end gap-1" title={day.date + ": " + money(day.total)}>
                                            <div className="w-full rounded-t-sm bg-primary/80" style={{ height: height + "%", minHeight: day.total > 0 ? "3px" : "0" }} />
                                            <span className="text-[10px] text-muted-foreground">{label}</span>
                                        </div>;
                                    })}
                                </div>
                            </div>;
                        })() : <p className="py-8 text-center text-sm text-muted-foreground">No daily sales data.</p>}
                    </div>
                </section>

                <section className="rounded-2xl border border-border overflow-hidden">
                    <div className="p-4 border-b border-border"><h2 className="font-semibold">Daily sales</h2><p className="text-xs text-muted-foreground mt-1">Showing 5 rows at a time · scroll for earlier dates.</p></div>
                    <div className="h-[288px] overflow-auto">
                        <table className="w-full text-sm">
                            <thead className="sticky top-0 z-10 bg-background text-muted-foreground"><tr><th className="h-12 whitespace-nowrap p-3 text-left font-medium">Date</th><th className="h-12 whitespace-nowrap p-3 text-right font-medium">Coins</th><th className="h-12 whitespace-nowrap p-3 text-right font-medium">Vouchers</th><th className="h-12 whitespace-nowrap p-3 text-right font-medium">Total</th></tr></thead>
                            <tbody>{report.daily_sales.map(day => <tr key={day.date} className="h-12 border-t border-border"><td className="whitespace-nowrap p-3">{day.date}</td><td className="whitespace-nowrap p-3 text-right tabular-nums">{money(day.coin)}</td><td className="whitespace-nowrap p-3 text-right tabular-nums">{money(day.voucher)}</td><td className="whitespace-nowrap p-3 text-right font-medium tabular-nums">{money(day.total)}</td></tr>)}</tbody>
                        </table>
                    </div>
                </section>

                <section className="rounded-2xl border border-border overflow-hidden">
                    <div className="p-4 border-b border-border flex items-center gap-2"><Coins size={17} /><div><h2 className="font-semibold">Recent transactions</h2><p className="text-xs text-muted-foreground mt-1">Latest {report.transaction_limit} records at most.</p></div></div>
                    <div className="h-[288px] overflow-auto">
                        <table className="w-full min-w-[760px] table-fixed text-sm">
                            <thead className="sticky top-0 z-10 bg-background text-muted-foreground"><tr><th className="h-12 whitespace-nowrap p-3 text-left font-medium">Date & time</th><th className="h-12 whitespace-nowrap p-3 text-left font-medium">Source / vendo</th><th className="h-12 whitespace-nowrap p-3 text-left font-medium">Transaction ID</th><th className="h-12 whitespace-nowrap p-3 text-right font-medium">Amount</th><th className="h-12 whitespace-nowrap p-3 text-right font-medium">Status</th></tr></thead>
                            <tbody>{report.transactions.length ? report.transactions.map(item => <tr key={item.transaction_id} className="h-12 border-t border-border">
                                <td className="whitespace-nowrap p-3">{item.date_time}</td><td className="truncate p-3"><p className="capitalize">{item.source}</p><p className="truncate text-xs text-muted-foreground">{item.vendo_name}</p></td><td className="truncate p-3 font-mono text-xs" title={item.transaction_id}>{item.transaction_id}</td><td className="whitespace-nowrap p-3 text-right tabular-nums">{money(item.amount)}</td><td className="whitespace-nowrap p-3 text-right capitalize">{item.status}</td>
                            </tr>) : <tr><td colSpan={5} className="p-6 text-center text-muted-foreground">No transactions recorded for this period.</td></tr>}</tbody>
                        </table>
                    </div>
                </section>
            </>}

            {!report && loading && <div className="py-16 text-center text-sm text-muted-foreground">Loading sales report…</div>}
        </div>
    );
}

export default AdminSalesMonitoring;
