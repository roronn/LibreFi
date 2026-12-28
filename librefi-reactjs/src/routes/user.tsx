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
    const userRef = useRef<UserType | undefined>(undefined);
    const [status, setStatus] = useState("--");
    const [voucherOpen, setVoucherOpen] = useState(false);
    const [vendoOfflineNotice, setVendoOfflineNotice] = useState(false);
    const [branding, setBranding] = useState({
        title: "//NetSnꝍpPisoWifi", subtitle: "",
        slash_color: "#facc15", title_color: "#000000",
        title_font_size: 24, title_font_weight: 800, title_letter_spacing: "-0.025em",
        slash_font_size: 30, slash_letter_spacing: "-0.22em",
        subtitle_color: "#000000", subtitle_font_size: 14, subtitle_font_weight: 400
    });

    useEffect(() => {
        userRef.current = user;
    }, [user]);

    const handleVendoAssigned = useCallback((name: string) => {
        // Keep the existing selected-vendo record; it is no longer shown in the customer header.
        localStorage.setItem("librefi_selected_vendo_name", name);
    }, []);

    useEffect(() => {
        let active = true;
        fetch("/api/branding", { cache: "no-store" })
            .then(response => response.ok ? response.json() : null)
            .then(data => {
                if (active && data && typeof data.title === "string") {
                    setBranding(current => ({ ...current, ...data }));
                }
            })
            .catch(() => {
                // Keep the built-in default branding if the API is unavailable.
            });
        return () => { active = false; };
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

        if (res.status === 409) {
            // The previous session needs its saved recovery credential.
            // Open the existing voucher/recovery dialog so the customer can
            // enter the original retail voucher or coin recovery code.
            setStatus("Recovery required");
            setVoucherOpen(true);
            return;
        }

        if (res.status === 200) {
            const json = await res.json();

            if (
                typeof json.browser_token === "string" &&
                /^[0-9a-fA-F]{64}$/.test(json.browser_token)
            ) {
                // If the server resolved this browser to an already-linked
                // physical-device session, discard a key tied to a different
                // browser session before enrolling the key for this session.
                if (savedToken && savedToken !== json.browser_token) {
                    try {
                        await clearStoredCustomerKey();
                    } catch {
                        // Browser-token authentication remains the fallback.
                    }
                }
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

                const currentUser = userRef.current;
                const hasInternet =
                    currentUser &&
                    currentUser.remaining_seconds > 0 &&
                    !currentUser.paused;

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
        } catch {
            setStatus("Disconnected");
        }
    }, []);

    useEffect(() => {
        // Android's captive-portal WebView uses its own browser storage, but
        // /api/init resolves it to the existing physical-device session.
        // Initializing here lets the captive portal show the real session UI.
        init();
    }, [init]);

    useEffect(() => {
        const browserToken = user?.browser_token;
        if (!browserToken || !/^[0-9a-fA-F]{64}$/.test(browserToken)) return;

        let active = true;
        let requestInFlight = false;
        let controller: AbortController | null = null;

        const syncSessionStatus = async () => {
            if (!active || requestInFlight || document.visibilityState === "hidden") {
                return;
            }

            requestInFlight = true;
            controller = new AbortController();

            try {
                const response = await fetch("/api/session/status", {
                    method: "POST",
                    headers: { "Content-Type": "application/json" },
                    cache: "no-store",
                    body: JSON.stringify({ browser_token: browserToken }),
                    signal: controller.signal
                });

                if (!response.ok) return;

                const data = await response.json();
                if (
                    typeof data.remaining_seconds !== "number" ||
                    typeof data.paused !== "boolean"
                ) {
                    return;
                }

                if (!active) return;
                setUser((current) => {
                    if (!current || current.browser_token !== browserToken) {
                        return current;
                    }

                    return {
                        ...current,
                        remaining_seconds: Math.max(0, data.remaining_seconds),
                        paused: data.paused,
                        status: typeof data.status === "string" ? data.status : current.status,
                        now: typeof data.now === "number" ? data.now : current.now
                    };
                });
            } catch (error) {
                if (!(error instanceof DOMException && error.name === "AbortError")) {
                    console.error("Failed to synchronize customer session status", error);
                }
            } finally {
                requestInFlight = false;
                controller = null;
            }
        };

        const handleVisibilityChange = () => {
            if (document.visibilityState === "visible") {
                void syncSessionStatus();
            }
        };

        const interval = window.setInterval(() => {
            void syncSessionStatus();
        }, 10000);

        document.addEventListener("visibilitychange", handleVisibilityChange);
        window.addEventListener("focus", syncSessionStatus);
        void syncSessionStatus();

        return () => {
            active = false;
            window.clearInterval(interval);
            document.removeEventListener("visibilitychange", handleVisibilityChange);
            window.removeEventListener("focus", syncSessionStatus);
            controller?.abort();
        };
    }, [user?.browser_token]);

    useEffect(() => {
        const browserToken = user?.browser_token;
        if (!browserToken || !/^[0-9a-fA-F]{64}$/.test(browserToken)) return;

        const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
        const socketUrl = `${protocol}//${window.location.host}/ws/session`;
        let socket: WebSocket | null = null;
        let reconnectTimer: number | null = null;
        let pingTimer: number | null = null;
        let stopped = false;
        let reconnectDelay = 1000;

        const clearPing = () => {
            if (pingTimer !== null) {
                window.clearInterval(pingTimer);
                pingTimer = null;
            }
        };

        const connect = () => {
            if (stopped) return;

            socket = new WebSocket(socketUrl);

            socket.onopen = () => {
                reconnectDelay = 1000;
                socket?.send(JSON.stringify({
                    type: "ACK",
                    value: browserToken
                }));

                clearPing();
                pingTimer = window.setInterval(() => {
                    if (socket?.readyState === WebSocket.OPEN) {
                        socket.send(JSON.stringify({ type: "ping" }));
                    }
                }, 20000);
            };

            socket.onclose = () => {
                clearPing();
                if (stopped) return;

                reconnectTimer = window.setTimeout(connect, reconnectDelay);
                reconnectDelay = Math.min(reconnectDelay * 2, 10000);
            };

            socket.onerror = () => {
                socket?.close();
            };
        };

        connect();

        return () => {
            stopped = true;
            clearPing();
            if (reconnectTimer !== null) {
                window.clearTimeout(reconnectTimer);
            }
            socket?.close();
        };
    }, [user?.browser_token]);


    useEffect(() => {
        if (user?.paused) {
            setStatus("Paused");
            return;
        }

        if (user?.browser_token) {
            void testConnection();
        }
    }, [user?.browser_token, user?.paused, testConnection]);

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
        <div
            className="grid place-items-center min-h-screen [@supports(height:100dvh)]:min-h-dvh w-full"
            style={{ colorScheme: "light" }}
        >
            <main className="max-w-lg w-full px-6 py-8">
            <header className="text-center mb-8">
                <h1
                    className="font-extrabold"
                    style={{
                        color: branding.title_color,
                        fontSize: branding.title_font_size,
                        fontWeight: branding.title_font_weight,
                        letterSpacing: branding.title_letter_spacing,
                        lineHeight: 1.2
                    }}
                >
                    {branding.title.startsWith("//") && (
                        <span style={{
                            color: branding.slash_color,
                            fontSize: branding.slash_font_size,
                            fontWeight: 900,
                            letterSpacing: branding.slash_letter_spacing
                        }}>//</span>
                    )}
                    {(branding.title.startsWith("//") ? branding.title.slice(2) : branding.title)
                        .split("ꝍ")
                        .map((part, index, parts) => (
                            <span key={index}>
                                {part}
                                {index < parts.length - 1 && (
                                    <span style={{ fontSize: branding.slash_font_size }}>ꝍ</span>
                                )}
                            </span>
                        ))}
                </h1>
                {branding.subtitle && (
                    <p style={{
                        color: branding.subtitle_color,
                        fontSize: branding.subtitle_font_size,
                        fontWeight: branding.subtitle_font_weight
                    }}>
                        {branding.subtitle}
                    </p>
                )}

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
                    <Coin
                        onClose={init}
                        onVendoAssigned={handleVendoAssigned}
                        onVendoUnavailable={() => {
                            setVendoOfflineNotice(true);
                            setVoucherOpen(true);
                        }}
                    >
                        <Button
                            className="w-full h-14 rounded-xl text-base font-bold tracking-wide shadow-sm"
                        >
                            <CoinsIcon className="mr-2" size={21} />
                            INSERT COIN
                        </Button>
                    </Coin>
                </div>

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
                            open={voucherOpen}
                            onOpenChange={(nextOpen) => {
                                setVoucherOpen(nextOpen);
                                if (!nextOpen) setVendoOfflineNotice(false);
                            }}
                            vendoOfflineNotice={vendoOfflineNotice}
                            onRedeemed={async (browserToken, redeemedCode, preserveCustomerKey) => {
                                if (
                                    browserToken &&
                                    /^[0-9a-fA-F]{64}$/.test(browserToken)
                                ) {
                                    localStorage.setItem(
                                        "librefi_browser_token",
                                        browserToken
                                    );
                                    // A successful multi-device join has just registered
                                    // this key with the shared session, so keep it. Normal
                                    // redemption/recovery may replace the previous identity.
                                    if (!preserveCustomerKey) {
                                        try {
                                            await clearStoredCustomerKey();
                                        } catch {
                                            // Browser-token authentication remains the fallback.
                                        }
                                    }
                                }

                                if (redeemedCode) {
                                    localStorage.setItem(
                                        "librefi_last_voucher",
                                        redeemedCode
                                    );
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

            </main>
        </div>
    );
}

export default User;

