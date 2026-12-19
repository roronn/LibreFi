import { useCallback, useEffect, useState } from "react";
import { Coins, Activity } from "lucide-react";
import { adminQuery } from "#lib/utils";
import { useLocation } from "wouter";

interface DashboardData {
    total_coins: number;
    total_users: number;
    total_active_users: number;
}

export default function AdminDashboard() {
    const [, setLocation] = useLocation();
    const [data, setData] = useState<DashboardData | null>(null);

    const getDashboard = useCallback(async () => {
        try {
            const response = await fetch(
                "/api/admin/dashboard?payload=" + encodeURIComponent(adminQuery({ id: 1 })),
                { cache: "no-store" }
            );
            if (response.ok) {
                setData(await response.json());
            } else if (response.status === 401 || response.status === 403) {
                setLocation("/");
            }
        } catch {
            // Keep the last successful dashboard snapshot during brief network interruptions.
        }
    }, [setLocation]);

    useEffect(() => {
        void getDashboard();
        const timer = window.setInterval(() => void getDashboard(), 30000);
        return () => window.clearInterval(timer);
    }, [getDashboard]);

    return (
        <div className="p-4 pt-0 pb-24 grid grid-cols-1 md:grid-cols-2 gap-4">
            <section className="min-h-64 rounded-3xl border border-border p-6 flex flex-col justify-center items-center text-center relative overflow-hidden">
                <Activity size={112} className="absolute top-5 right-5 text-foreground/5" />
                <h2 className="text-muted-foreground font-medium text-lg">Active Users</h2>
                <p className="text-7xl font-bold mt-3 text-primary">{data?.total_active_users ?? "—"}</p>
                <p className="text-sm text-muted-foreground mt-4">
                    Out of <span className="font-semibold text-foreground">{data?.total_users ?? "—"}</span> total users
                </p>
            </section>

            <section className="min-h-64 rounded-3xl border border-border p-6 flex flex-col justify-center items-center text-center relative overflow-hidden">
                <Coins size={112} className="absolute top-5 right-5 text-foreground/5" />
                <h2 className="text-muted-foreground font-medium text-lg">Total Revenue</h2>
                <div className="flex items-end gap-1 mt-3">
                    <span className="text-3xl font-semibold text-muted-foreground mb-1">₱</span>
                    <p className="text-6xl font-bold">{data?.total_coins.toLocaleString() ?? "—"}</p>
                </div>
                <p className="text-sm text-muted-foreground mt-4">Open System Health for live device and network status.</p>
            </section>
        </div>
    );
}
