import { useEffect, useState, type FormEvent } from "react";
import AdminDashboard from "#components/admin/Dashboard";
import AdminLayout from "#components/admin/Layout";
import AdminSettings from "#components/admin/Settings";
import AdminUsers from "#components/admin/Users";
import AdminVendos from "#components/admin/Vendos";
import AdminVouchRates from "#components/admin/VouchRates";
import { Route, Switch } from "wouter";

type AuthStatus = { setup_required: boolean; authenticated: boolean };

function AdminAccess() {
    const [status, setStatus] = useState<AuthStatus | null>(null);
    const [password, setPassword] = useState("");
    const [confirmPassword, setConfirmPassword] = useState("");
    const [busy, setBusy] = useState(false);
    const [error, setError] = useState("");

    async function refreshStatus() {
        try {
            const response = await fetch("/api/admin/auth/status", { cache: "no-store" });
            const data = await response.json();
            if (!response.ok) throw new Error(data.error || "Unable to check admin access.");
            setStatus(data);
        } catch (err) {
            setError(err instanceof Error ? err.message : "Unable to connect to LibreFi.");
        }
    }

    useEffect(() => { void refreshStatus(); }, []);

    async function submit(event: FormEvent) {
        event.preventDefault();
        setError("");
        if (status?.setup_required && password !== confirmPassword) {
            setError("The passwords do not match.");
            return;
        }
        setBusy(true);
        try {
            const endpoint = status?.setup_required ? "setup" : "login";
            const response = await fetch(`/api/admin/auth/${endpoint}`, {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ password })
            });
            const data = await response.json();
            if (!response.ok) throw new Error(data.error || "Admin authentication failed.");
            await refreshStatus();
            setPassword("");
            setConfirmPassword("");
        } catch (err) {
            setError(err instanceof Error ? err.message : "Admin authentication failed.");
        } finally {
            setBusy(false);
        }
    }

    if (!status) {
        return <div className="min-h-screen grid place-items-center p-6 text-sm text-muted-foreground">{error || "Checking admin access..."}</div>;
    }
    if (status.authenticated) return null;

    return (
        <div className="min-h-screen grid place-items-center bg-background text-foreground p-5">
            <form onSubmit={submit} className="w-full max-w-sm rounded-2xl border border-border bg-card p-6 flex flex-col gap-4 shadow-sm">
                <div>
                    <h1 className="text-xl font-semibold">{status.setup_required ? "Set up Admin Password" : "Admin Login"}</h1>
                    <p className="text-sm text-muted-foreground mt-1">
                        {status.setup_required ? "Create the first password to secure the LibreFi admin panel." : "Enter your admin password to continue."}
                    </p>
                </div>
                <label className="text-sm flex flex-col gap-1.5">
                    Admin password
                    <input required minLength={12} maxLength={128} type="password" autoComplete={status.setup_required ? "new-password" : "current-password"} value={password} onChange={e => setPassword(e.target.value)} className="h-10 rounded-lg border border-input bg-background px-3 outline-none focus:ring-2 focus:ring-ring" />
                </label>
                {status.setup_required && (
                    <label className="text-sm flex flex-col gap-1.5">
                        Confirm password
                        <input required minLength={12} maxLength={128} type="password" autoComplete="new-password" value={confirmPassword} onChange={e => setConfirmPassword(e.target.value)} className="h-10 rounded-lg border border-input bg-background px-3 outline-none focus:ring-2 focus:ring-ring" />
                    </label>
                )}
                {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
                <button disabled={busy} className="h-10 rounded-lg bg-primary text-primary-foreground font-medium disabled:opacity-60">
                    {busy ? "Please wait..." : status.setup_required ? "Create Admin Password" : "Log In"}
                </button>
                {status.setup_required && <p className="text-xs text-muted-foreground">Use at least 12 characters. The password is stored as a secure Argon2 hash.</p>}
            </form>
        </div>
    );
}

export function Admin() {
    const [authenticated, setAuthenticated] = useState(false);
    const [ready, setReady] = useState(false);

    useEffect(() => {
        fetch("/api/admin/auth/status", { cache: "no-store" })
            .then(response => response.json())
            .then((data: AuthStatus) => { setAuthenticated(data.authenticated); setReady(true); })
            .catch(() => setReady(true));
    }, []);

    async function logout() {
        await fetch("/api/admin/auth/logout", { method: "POST" });
        setAuthenticated(false);
        window.location.reload();
    }

    return (
        <>
            <AdminAccess />
            {ready && authenticated && (
                <>
                    <button onClick={logout} className="fixed right-4 top-4 z-[60] rounded-lg border border-border bg-background px-3 py-2 text-xs font-medium shadow-sm">Log out</button>
                    <AdminLayout>
                        <Switch>
                            <Route path="/"><AdminDashboard /></Route>
                            <Route path="/dashboard"><AdminDashboard /></Route>
                            <Route path="/users"><AdminUsers /></Route>
                            <Route path="/vendos"><AdminVendos /></Route>
                            <Route path="/vouch_rates"><AdminVouchRates /></Route>
                            <Route path="/settings"><AdminSettings /></Route>
                        </Switch>
                    </AdminLayout>
                </>
            )}
        </>
    );
}

export default Admin;
