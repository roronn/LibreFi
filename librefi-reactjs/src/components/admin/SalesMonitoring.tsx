import { useCallback, useEffect, useState } from "react";
import { CalendarDays, Coins, RefreshCw, Wifi, WifiOff } from "lucide-react";
import { adminQuery } from "#lib/utils";
import { Button } from "../ui/button";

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

interface MonthlyTotal {
    month: string;
    coin: number;
    voucher: number;
    total: number;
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
    period: "month";
    monthly_sales: MonthlyTotal[];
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
    const [report, setReport] = useState<SalesReport | null>(null);
    const [loading, setLoading] = useState(true);
    const [error, setError] = useState("");

    const loadReport = useCallback(async () => {
        setLoading(true);
        setError("");
        try {
            const payload = encodeURIComponent(adminQuery({ id: 1 }));
            const response = await fetch(`/api/admin/sales-monitoring?payload=${payload}`);
            if (!response.ok) {
                if (response.status === 401 || response.status === 403) {
                    window.location.href = "/admin";
                    return;
                }
                throw new Error("Unable to load sales report.");
            }
            const data = await response.json() as Partial<SalesReport>;
            if (!data.ok) throw new Error("The sales report could not be generated.");

            // Keep the page usable if an older or partial API response omits a collection.
            setReport({
                ...data,
                totals: {
                    selected_period: 0,
                    today: 0,
                    week: 0,
                    month: 0,
                    coin_selected_period: 0,
                    voucher_selected_period: 0,
                    coin_today: 0,
                    voucher_today: 0,
                    ...(data.totals ?? {}),
                },
                monthly_sales: Array.isArray(data.monthly_sales) ? data.monthly_sales : [],
                daily_sales: Array.isArray(data.daily_sales) ? data.daily_sales : [],
                per_vendo: Array.isArray(data.per_vendo) ? data.per_vendo : [],
                transactions: Array.isArray(data.transactions) ? data.transactions : [],
                highest_earning_vendo: data.highest_earning_vendo ?? null,
                transaction_limit: data.transaction_limit ?? 50,
            } as SalesReport);
        } catch (err) {
            setError(err instanceof Error ? err.message : "Unable to load sales report.");
        } finally {
            setLoading(false);
        }
    }, []);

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
                <Button size="icon" variant="outline" onClick={loadReport} disabled={loading} aria-label="Refresh sales report">
                    <RefreshCw size={16} className={loading ? "animate-spin" : ""} />
                </Button>
            </div>

            {error && <div className="rounded-xl border border-destructive/30 p-4 text-sm text-destructive">{error}</div>}

            {report && <>
                <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                    <div className="rounded-2xl border border-border p-5">
                        <p className="text-sm text-muted-foreground">Total sales · This month</p>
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

                <section className="rounded-2xl border border-border p-4">
                    <div className="flex flex-wrap items-center justify-between gap-3">
                        <div>
                            <h2 className="font-semibold">Sales · Last 4 months</h2>
                            <p className="mt-1 text-xs text-muted-foreground">Monthly totals, split into coin payments and voucher redemptions.</p>
                        </div>
                        <div className="flex items-center gap-4 text-xs text-muted-foreground">
                            <span className="inline-flex items-center gap-1.5"><span className="h-2.5 w-2.5 rounded-sm bg-primary" />Coins</span>
                            <span className="inline-flex items-center gap-1.5"><span className="h-2.5 w-2.5 rounded-sm bg-emerald-500" />Vouchers</span>
                        </div>
                    </div>
                    <div className="mt-5 grid min-h-44 grid-cols-4 gap-2 sm:gap-4">
                        {(() => {
                            // Always render four month slots, even if an older backend response
                            // omits monthly_sales or returns an empty collection.
                            const chartMonths = report.monthly_sales.length
                                ? report.monthly_sales
                                : Array.from({ length: 4 }, (_, index) => {
                                    const date = new Date();
                                    date.setDate(1);
                                    date.setMonth(date.getMonth() - (3 - index));
                                    return {
                                        month: date.toLocaleDateString("en-PH", { month: "short", year: "numeric" }),
                                        coin: 0,
                                        voucher: 0,
                                        total: 0,
                                    };
                                });
                            const maxTotal = Math.max(1, ...chartMonths.map(item => item.total));
                            return chartMonths.map(item => (
                                <div key={item.month} className="min-w-0 text-center">
                                    <p className="truncate text-[11px] font-medium tabular-nums sm:text-xs">{money(item.total)}</p>
                                    <div className="mt-2 flex h-36 items-end justify-center gap-1 border-b border-border px-1">
                                        <div
                                            className="w-5 shrink-0 rounded-t-sm bg-primary sm:w-7"
                                            style={{ height: `${item.coin > 0 ? Math.max(2, item.coin / maxTotal * 100) : 0}%`, minHeight: "4px" }}
                                            title={`Coins: ${money(item.coin)}`}
                                        />
                                        <div
                                            className="w-5 shrink-0 rounded-t-sm bg-emerald-500 sm:w-7"
                                            style={{ height: `${item.voucher > 0 ? Math.max(2, item.voucher / maxTotal * 100) : 0}%`, minHeight: "4px" }}
                                            title={`Vouchers: ${money(item.voucher)}`}
                                        />
                                    </div>
                                    <p className="mt-2 truncate text-[11px] text-muted-foreground sm:text-xs">{item.month}</p>
                                </div>
                            ));
                        })()}
                    </div>
                </section>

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
