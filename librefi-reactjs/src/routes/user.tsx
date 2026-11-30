import Coin from "#components/Coin";
import More, { Price } from "#components/More";
import Timer from "#components/Timer";
import { Button } from "#components/ui/button";
import Voucher from "#components/Voucher";
import {
    CoinsIcon,
    EllipsisVertical,
    PhilippinePeso,
    Loader2Icon,
    PauseIcon,
    PlayIcon,
    Ticket
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { UserType } from ".././types/user";
import { toast } from "#components/ui/toast";
import {
    authenticateStoredCustomerKey,
    clearStoredCustomerKey,
    registerCustomerKey
} from "#lib/customerIdentity";

function User() {
    const [user, setUser] = useState<UserType>();
    const [status, setStatus] = useState("--");
    const [lastVoucher, setLastVoucher] = useState(
        () => localStorage.getItem("librefi_last_voucher") || ""
    );

    useEffect(() => {
        const savedVoucher = localStorage.getItem("librefi_last_voucher") || "";
        if (!savedVoucher) return;

        setLastVoucher(savedVoucher);

        void (async () => {
            try {
                const response = await fetch("/api/voucher/recovery-status", {
                    method: "POST",
                    headers: { "Content-Type": "application/json" },
                    body: JSON.stringify({ code: savedVoucher })
                });

                if (!response.ok) return;
                const data = await response.json();
                const recoveryStatus = typeof data.status === "string" ? data.status : "";

                if (["invalid", "superseded"].includes(recoveryStatus)) {
                    localStorage.removeItem("librefi_last_voucher");
                    setLastVoucher("");
                }
                // Keep the reminder for expired vouchers; it does not reactivate a session.
            } catch {
                // Keep showing the locally saved reminder if the status check is unavailable.
            }
        })();
    }, []);

    const init = useCallback(async () => {
        let savedToken = localStorage.getItem("librefi_browser_token");

        // Prefer the device's Ed25519 key. If key storage or signing is
        // unavailable, retain the existing browser-token fallback.
        try {
            const keyToken = await authenticateStoredCustomerKey();
            if (keyToken) {
                savedToken = keyToken;
                localStorage.setItem("librefi_browser_token", keyToken);
            }
        } catch {
            // If the key exists but cannot be checked and no token remains,
            // do not silently create a different session.
            if (!savedToken) return;
        }

        const params = new URLSearchParams({ _: String(Date.now()) });
        if (savedToken) params.set("browser_token", savedToken);

        const res = await fetch(`/api/init?${params.toString()}`, {
            method: "GET"
        });

        if (res.status === 200) {
            const json = await res.json();

            if (
                typeof json.browser_token === "string" &&
                /^[0-9a-fA-F]{64}$/.test(json.browser_token)
            ) {
                localStorage.setItem("librefi_browser_token", json.browser_token);
                try {
                    await registerCustomerKey(json.browser_token);
                } catch {
                    // Token authentication remains available if key enrollment fails.
                }
            }

            setUser(json);
        }
    }, []);

    const testConnection = useCallback(async () => {
        try {
            setStatus("Testing");

            const res = await fetch(
                `https://dns.google/resolve?name=google.com&_=${Date.now()}`,
                {
                    method: "GET",
                    signal: AbortSignal.timeout(2000)
                }
            );

            if (res.status === 200) {
                setStatus("Connected");

                const hasInternet =
                    user && user.remaining_seconds > 0 && !user.paused;

                if (hasInternet && window.location.pathname !== "/") {
                    const url = new URL(window.location.href);
                    const r = parseInt(url.searchParams.get("r") || "0");

                    if (r >= 2) {
                        window.location.replace("/");
                    } else {
                        url.searchParams.set("r", (r + 1).toString());
                        window.location.replace(url.toString());
                        window.location.reload();
                    }
                    return;
                }
            }
        } catch (error) {
            setStatus("Disconnected");
        }
    }, []);

    // React StrictMode can replay mount effects during development.
    // Keep customer identity recovery and /api/init single-flight so two
    // simultaneous attempts cannot both reuse a revoked IndexedDB key.
    const initInFlight = useRef<Promise<void> | null>(null);

    useEffect(() => {
        if (initInFlight.current) return;

        const pending = init();
        initInFlight.current = pending;
        void pending.finally(() => {
            if (initInFlight.current === pending) {
                initInFlight.current = null;
            }
        });
    }, [init]);

    useEffect(() => {
        const browserToken = user?.browser_token;
        if (!browserToken || !/^[0-9a-fA-F]{64}$/.test(browserToken)) return;

        let stopped = false;
        let socket: WebSocket | null = null;
        let reconnectTimer: number | null = null;
        let heartbeatTimer: number | null = null;

        const connect = () => {
            if (stopped) return;

            const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
            socket = new WebSocket(`${protocol}//${window.location.host}/ws/session`);

            socket.onopen = () => {
                if (!socket || socket.readyState !== WebSocket.OPEN) return;
                socket.send(JSON.stringify({ type: "ACK", value: browserToken }));

                heartbeatTimer = window.setInterval(() => {
                    if (socket?.readyState === WebSocket.OPEN) {
                        socket.send(JSON.stringify({ type: "ping" }));
                    }
                }, 20000);
            };

            socket.onclose = () => {
                if (heartbeatTimer !== null) {
                    window.clearInterval(heartbeatTimer);
                    heartbeatTimer = null;
                }
                if (!stopped) reconnectTimer = window.setTimeout(connect, 2000);
            };

            socket.onerror = () => socket?.close();
        };

        connect();

        return () => {
            stopped = true;
            if (reconnectTimer !== null) window.clearTimeout(reconnectTimer);
            if (heartbeatTimer !== null) window.clearInterval(heartbeatTimer);
            socket?.close();
        };
    }, [user?.browser_token]);

    useEffect(() => {
        (async () => {
            if (user && user.paused) {
                setStatus("Paused");
                return;
            }

            if (user) await testConnection();
        })();
    }, [user]);

    async function handlePlayPause() {
        const playPauseRequest = async () => {
            const browserToken = localStorage.getItem("librefi_browser_token");
            const res = await fetch("/api/play_pause", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ browser_token: browserToken })
            });

            if (!res.ok) {
                let serverErrorMessage = "Failed to update status";

                try {
                    const errorData = await res.json();
                    serverErrorMessage =
                        errorData.error || serverErrorMessage;
                } catch {
                    const textError = await res.text();
                    if (textError) serverErrorMessage = textError;
                }

                throw new Error(serverErrorMessage);
            }

            const json = await res.json();

            if (user) {
                setUser({
                    ...user,
                    remaining_seconds: json.remaining_seconds,
                    now: json.now,
                    pause_attempts: json.pause_attempts,
                    paused: json.paused
                });

                return json;
            } else {
                throw new Error("User session not found.");
            }
        };

        toast.promise(
            playPauseRequest(),
            {
                loading: {
                    title: "Updating status...",
                    description: "Please wait while we update your connection."
                },
                success: {
                    title: "Success",
                    description: "Status has been updated successfully."
                },
                error: (err) => ({
                    title: "Update failed",
                    description:
                        err instanceof Error
                            ? err.message
                            : "Something went wrong."
                })
            },
            { position: "top-center" }
        );
    }


    return (
        <div className="grid place-items-center min-h-screen [@supports(height:100dvh)]:min-h-dvh w-screen">
            <main className="max-w-lg w-full px-6 py-8">
            <header className="text-center mb-8">
                <h1 className="text-2xl font-extrabold tracking-tight">
                    <span className="text-3xl text-yellow-400 font-black tracking-[-0.22em]">//</span><span>NetSn<span className="text-3xl font-extrabold tracking-tight">ꝍ</span>pPisoWifi</span>
                </h1>

                    <div className="mt-3 flex items-center justify-center gap-2 text-sm text-foreground/70">
                        {status === "Testing" ? (
                            <Loader2Icon size={14} className="animate-spin" />
                        ) : (
                            <span
                                className={`h-2 w-2 rounded-full ${
                                    status === "Connected"
                                        ? "bg-green-500"
                                        : status === "Paused"
                                          ? "bg-yellow-400"
                                          : "bg-red-500"
                                }`}
                            />
                        )}
                        <span>{status}</span>
                    </div>
                </header>

                <section className="bg-amber-50/30 dark:bg-amber-300/5 rounded-2xl">
                    <div className="w-full flex justify-center backdrop-blur-3xl py-5">
                        <Timer user={user} />
                    </div>
                </section>

                <div className="mt-6">
                    <Coin onClose={init}>
                        <Button
                            className="w-full h-14 rounded-xl text-base font-bold tracking-wide shadow-sm"
                        >
                            <CoinsIcon className="mr-2" size={21} />
                            INSERT COIN
                        </Button>
                    </Coin>
                </div>

                {lastVoucher && (
                    <section className="mt-4 rounded-xl border p-3 text-center">
                        <p className="text-sm font-medium">Your last voucher</p>
                        <p className="mt-1 font-mono text-lg tracking-wide">{lastVoucher}</p>
                    </section>
                )}

                <nav className="w-full flex items-start justify-center gap-8 mt-8">
                    <div className="flex flex-col items-center">
                        <Button
                            onClick={handlePlayPause}
                            variant="outline"
                            size="icon-lg"
                            className="rounded-xl"
                        >
                            {user?.paused ? (
                                <PlayIcon className="text-green-500" />
                            ) : (
                                <PauseIcon className="text-yellow-400" />
                            )}
                        </Button>
                        <span className="text-[0.7rem] text-center mt-2 text-foreground/60">
                            {user?.paused ? "PLAY" : "PAUSE"}
                        </span>
                    </div>

                    <div className="flex flex-col items-center">
                        <Voucher
                            onRedeemed={async (browserToken, redeemedCode) => {
                                if (
                                    browserToken &&
                                    /^[0-9a-fA-F]{64}$/.test(browserToken)
                                ) {
                                    localStorage.setItem(
                                        "librefi_browser_token",
                                        browserToken
                                    );
                                    // Recovery or expired-session replacement revokes
                                    // the old key. Remove it so init can enroll a fresh key.
                                    try {
                                        await clearStoredCustomerKey();
                                    } catch {
                                        // Browser-token authentication remains the fallback.
                                    }
                                }

                                if (redeemedCode) {
                                    localStorage.setItem(
                                        "librefi_last_voucher",
                                        redeemedCode
                                    );
                                    setLastVoucher(redeemedCode);
                                }

                                await init();
                            }}
                        >
                            <Button
                                variant="outline"
                                size="icon-lg"
                                className="rounded-xl"
                            >
                                <Ticket />
                            </Button>
                        </Voucher>
                        <span className="text-[0.7rem] text-center mt-2 text-foreground/60">
                            VOUCHER
                        </span>
                    </div>

                    <div className="flex flex-col items-center">
                        <Price>
                            <Button
                                variant="outline"
                                size="icon-lg"
                                className="rounded-xl"
                            >
                                <PhilippinePeso />
                            </Button>
                        </Price>
                        <span className="text-[0.7rem] text-center mt-2 text-foreground/60">
                            PRICE
                        </span>
                    </div>

                    <div className="flex flex-col items-center">
                        <More user={user}>
                            <Button
                                variant="outline"
                                size="icon-lg"
                                className="rounded-xl"
                            >
                                <EllipsisVertical />
                            </Button>
                        </More>
                        <span className="text-[0.7rem] text-center mt-2 text-foreground/60">
                            MORE
                        </span>
                    </div>
                </nav>
                <footer className="text-center mt-8 text-xs text-foreground/50">
                    {'\u00A9'}2026 LibreFi by @nel003
                </footer>
            </main>
        </div>
    );
}

export default User;

