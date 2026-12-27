import { useRef, useState, type ReactElement } from "react";
import {
    Dialog,
    DialogTrigger,
    DialogContent,
    DialogHeader,
    DialogTitle,
    DialogDescription
} from "../components/ui/dialog";
import CircularProgress from "./ui/circleProgress";
import { Button } from "./ui/button";
import { toast } from "./ui/toast";

function Progress({ timeLeft, totalCoins }: { timeLeft: number; totalCoins: number }) {
    const progress = Math.max(0, Math.min(100, (timeLeft / 30) * 100));

    return (<>
        <div className="relative flex justify-center w-full">
            <CircularProgress progressClassName={`opacity-60 ${progress <= 25 ? "stroke-yellow-400" : "stroke-primary"}`} size={250} strokeWidth={15} value={progress} />
            <div className="w-full h-full grid place-items-center absolute top-0 left-0">
                <h1 className="font-medium text-5xl text-foreground/70">{'\u20B1'}{totalCoins}</h1>
            </div>
        </div>
    </>)
}

function Coin({ children, onClose, onVendoAssigned, onVendoUnavailable }: { children: ReactElement, onClose?: () => void, onVendoAssigned?: (name: string) => void, onVendoUnavailable?: () => void }) {
    const [isOpen, setIsOpen] = useState(false);
    const [timeLeft, setTimeLeft] = useState(30);
    const [totalCoins, setTotalCoins] = useState(0);
    const [lastVoucher, setLastVoucher] = useState("");
    const [recoveryStatus, setRecoveryStatus] = useState<boolean | null>(null);
    const [isCheckingRecovery, setIsCheckingRecovery] = useState(false);
    const [vendoOptions, setVendoOptions] = useState<Array<{ vendo_id: string; name: string }>>([]);
    const [isChoosingVendo, setIsChoosingVendo] = useState(false);
    const [isSelectingVendo, setIsSelectingVendo] = useState(false);
    const wsRef = useRef<WebSocket | null>(null);
    const pingRef = useRef<number | null>(null);
    const timerRef = useRef<number | null>(null);
    const countdownDeadlineRef = useRef<number | null>(null);
    const reconnectTimerRef = useRef<number | null>(null);
    const manualCloseRef = useRef(false);

    function closeModal() {
        manualCloseRef.current = true;
        if (reconnectTimerRef.current !== null) {
            window.clearTimeout(reconnectTimerRef.current);
            reconnectTimerRef.current = null;
        }
        setIsOpen(false);
        if (wsRef.current) {
            if (wsRef.current.readyState === WebSocket.OPEN) {
                wsRef.current.send(JSON.stringify({ type: "DONE" }));
            }
            wsRef.current.close();
            wsRef.current = null;
        }
        if (pingRef.current) {
            clearInterval(pingRef.current);
            pingRef.current = null;
        }
        if (timerRef.current) {
            clearInterval(timerRef.current);
            timerRef.current = null;
        }
        countdownDeadlineRef.current = null;
        setTotalCoins(0);
        setVendoOptions([]);
        setIsChoosingVendo(false);
        setIsSelectingVendo(false);
        onClose?.();
    }

    async function loadLastVoucher() {
        const savedVoucher = localStorage.getItem("librefi_last_voucher") || "";

        // Never show a browser-cached code until the backend confirms that it
        // is still the current recovery credential for an active session.
        setLastVoucher("");
        setRecoveryStatus(null);

        if (!savedVoucher) return;

        setIsCheckingRecovery(true);
        try {
            const response = await fetch("/api/voucher/recovery-status", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({
                    code: savedVoucher,
                    browser_token: localStorage.getItem("librefi_browser_token")
                })
            });

            if (response.ok) {
                const data = await response.json();
                const status = typeof data.status === "string" ? data.status : null;

                if (data.recoverable === true || status === "pending") {
                    // Keep a valid voucher during the disconnect grace period.
                    setLastVoucher(savedVoucher);
                    setRecoveryStatus(data.recoverable === true);
                } else if (["invalid", "superseded"].includes(status || "")) {
                    localStorage.removeItem("librefi_last_voucher");
                    setLastVoucher("");
                    setRecoveryStatus(false);
                } else if (data.recoverable === false) {
                    // Older backend responses cannot distinguish pending from
                    // invalid, so preserve the voucher rather than lose recovery.
                    setLastVoucher(savedVoucher);
                    setRecoveryStatus(false);
                }
            }
        } catch (error) {
            console.error("Failed to check last voucher recovery status", error);
        } finally {
            setIsCheckingRecovery(false);
        }
    }

    async function handleCoin() {
        const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
        const wsUrl = `${protocol}//${window.location.host}/ws`;

        manualCloseRef.current = false;
        let paymentWindowStarted = false;
        let authenticated = false;
        let reconnectAttempts = 0;
        let loadingToastVisible = true;

        const loadingToast = toast.loading("Finding an available vendo...", {
            position: "top-center"
        });

        const dismissLoadingToast = () => {
            if (!loadingToastVisible) return;
            loadingToastVisible = false;
            toast.dismiss(loadingToast);
        };

        const clearConnectionUi = () => {
            if (pingRef.current !== null) {
                window.clearInterval(pingRef.current);
                pingRef.current = null;
            }
            if (timerRef.current !== null) {
                window.clearInterval(timerRef.current);
                timerRef.current = null;
            }
            countdownDeadlineRef.current = null;
            setIsOpen(false);
            setTotalCoins(0);
            setVendoOptions([]);
            setIsChoosingVendo(false);
            setIsSelectingVendo(false);
        };

        const finishAfterConnectionFailure = () => {
            manualCloseRef.current = true;
            dismissLoadingToast();
            clearConnectionUi();

            if (authenticated || paymentWindowStarted) {
                toast.error("Vendo connection lost", {
                    description: "The connection to the selected vendo was closed. Please try again.",
                    position: "top-center"
                });
            } else {
                toast.error("Coinslot is not available!", {
                    description: "Cannot contact coinslot within 6 seconds.",
                    position: "top-center"
                });
            }
            onClose?.();
        };

        const connect = () => {
            if (manualCloseRef.current) return;

            let ws: WebSocket;
            try {
                ws = new WebSocket(wsUrl);
            } catch {
                finishAfterConnectionFailure();
                return;
            }
            wsRef.current = ws;

            let socketAuthenticated = false;
            let serverResponseReceived = false;

            const connectionTimeout = window.setTimeout(() => {
                if (!serverResponseReceived && ws.readyState !== WebSocket.CLOSED) {
                    ws.close();
                }
            }, 6000);

            ws.onopen = () => {
                const browserToken = localStorage.getItem("librefi_browser_token");
                if (!browserToken || !/^[0-9a-fA-F]{64}$/.test(browserToken)) {
                    manualCloseRef.current = true;
                    dismissLoadingToast();
                    toast.error("Customer session is not ready", {
                        description: "Reload the Wi-Fi page and try again.",
                        position: "top-center"
                    });
                    ws.close();
                    return;
                }

                ws.send(JSON.stringify({
                    type: "ACK",
                    value: browserToken
                }));
            };

            ws.onmessage = (event) => {
                try {
                    const data = JSON.parse(event.data);

                    if (data.type === "CUSTOMER_AUTH_OK") {
                        socketAuthenticated = true;
                        authenticated = true;
                        return;
                    }

                    if (data.type === "VENDO_OPTIONS") {
                        serverResponseReceived = true;
                        window.clearTimeout(connectionTimeout);
                        const options = Array.isArray(data.available)
                            ? data.available.filter((item: unknown): item is { vendo_id: string; name: string } =>
                                !!item &&
                                typeof item === "object" &&
                                typeof (item as { vendo_id?: unknown }).vendo_id === "string" &&
                                typeof (item as { name?: unknown }).name === "string"
                            )
                            : [];

                        if (options.length === 0) {
                            manualCloseRef.current = true;
                            dismissLoadingToast();
                            onVendoUnavailable?.();
                            if (wsRef.current === ws) wsRef.current = null;
                            ws.close();
                            return;
                        }

                        dismissLoadingToast();
                        setVendoOptions(options);
                        setIsSelectingVendo(false);
                        setIsChoosingVendo(true);
                        setIsOpen(true);
                        return;
                    }

                    if (data.type === "VENDO_ASSIGNED") {
                        serverResponseReceived = true;
                        window.clearTimeout(connectionTimeout);
                        dismissLoadingToast();
                        setIsChoosingVendo(false);
                        setIsSelectingVendo(false);
                        setVendoOptions([]);
                        const vendoName = typeof data.vendo_name === "string" ? data.vendo_name : "";
                        if (vendoName) onVendoAssigned?.(vendoName);
                        setIsOpen(true);

                        // Reconnects restore the same server reservation. Do not
                        // restart the customer's 30-second coin-insertion window.
                        if (paymentWindowStarted) return;
                        paymentWindowStarted = true;
                        void loadLastVoucher();
                        countdownDeadlineRef.current = Date.now() + 30_000;
                        setTimeLeft(30);

                        if (timerRef.current !== null) {
                            window.clearInterval(timerRef.current);
                        }
                        timerRef.current = window.setInterval(() => {
                            const deadline = countdownDeadlineRef.current;
                            if (deadline === null) return;

                            const remaining = Math.max(0, (deadline - Date.now()) / 1000);
                            setTimeLeft(remaining);

                            if (remaining <= 0) {
                                if (timerRef.current !== null) {
                                    window.clearInterval(timerRef.current);
                                    timerRef.current = null;
                                }
                                countdownDeadlineRef.current = null;
                                window.setTimeout(closeModal, 0);
                            }
                        }, 100);

                        if (pingRef.current === null) {
                            pingRef.current = window.setInterval(() => {
                                const activeSocket = wsRef.current;
                                if (activeSocket?.readyState === WebSocket.OPEN) {
                                    activeSocket.send(JSON.stringify({ type: "ping" }));
                                }
                            }, 500);
                        }
                        return;
                    }

                    if (data.type === "VENDO_ASSIGNMENT_FAILED") {
                        setIsSelectingVendo(false);
                        toast.error("Vendo selection failed", {
                            description: typeof data.reason === "string" ? data.reason : "Please choose an available vendo.",
                            position: "top-center"
                        });
                        return;
                    }

                    if (data.error) {
                        manualCloseRef.current = true;
                        window.clearTimeout(connectionTimeout);
                        dismissLoadingToast();
                        toast.error("Coinslot is not available!", {
                            description: data.error,
                            position: "top-center"
                        });
                        if (wsRef.current === ws) wsRef.current = null;
                        ws.close();
                        return;
                    }

                    if (data.type === "notify") {
                        // Notifications do not restart or shorten the coin insertion window.
                    } else if (data.type === "timer") {
                        // The customer session countdown is synchronized separately
                        // with the server; this is only the coin-insertion window.
                    } else if (data.type === "coin") {
                        if (
                            typeof data.recovery_voucher === "string" &&
                            /^[a-z0-9]{6,7}$/.test(data.recovery_voucher)
                        ) {
                            localStorage.setItem("librefi_last_voucher", data.recovery_voucher);
                            setLastVoucher(data.recovery_voucher);
                            setRecoveryStatus(false);
                            setIsCheckingRecovery(false);
                        }

                        countdownDeadlineRef.current = Date.now() + 30_000;
                        setTimeLeft(30);
                        const amount = data.value || 0;
                        let seconds = data.time || 0;

                        if (
                            typeof data.browser_token === "string" &&
                            /^[0-9a-fA-F]{64}$/.test(data.browser_token)
                        ) {
                            localStorage.setItem("librefi_browser_token", data.browser_token);
                        }

                        let timeStr = "";
                        if (seconds >= 3600) {
                            timeStr += Math.floor(seconds / 3600) + "h ";
                            seconds %= 3600;
                        }
                        if (seconds >= 60) {
                            timeStr += Math.floor(seconds / 60) + "m ";
                            seconds %= 60;
                        }
                        if (seconds > 0 || timeStr === "") {
                            timeStr += seconds + "s";
                        }

                        setTotalCoins((previous) => previous + amount);
                        toast.success("Coin Inserted", {
                            description: `Added ${amount} pesos (${timeStr.trim()})`,
                            position: "top-center"
                        });
                    }
                } catch (error) {
                    console.error("Failed to parse message", error);
                }
            };

            ws.onerror = () => {
                // Let onclose handle retries and final error reporting.
                ws.close();
            };

            ws.onclose = () => {
                window.clearTimeout(connectionTimeout);
                if (wsRef.current !== ws) return;
                wsRef.current = null;

                if (manualCloseRef.current) return;

                const deadline = countdownDeadlineRef.current;
                const insertionWindowActive =
                    paymentWindowStarted &&
                    deadline !== null &&
                    Date.now() < deadline;
                const canRetry =
                    insertionWindowActive ||
                    authenticated ||
                    reconnectAttempts < 3;

                if (canRetry && reconnectAttempts < 8) {
                    reconnectAttempts += 1;
                    const delay = Math.min(500 * (2 ** (reconnectAttempts - 1)), 5000);
                    reconnectTimerRef.current = window.setTimeout(() => {
                        reconnectTimerRef.current = null;
                        connect();
                    }, delay);
                    return;
                }

                finishAfterConnectionFailure();
            };
        };

        connect();
    }

    return (
        <Dialog open={isOpen}>
            <DialogTrigger onClick={handleCoin} render={children}>
                Subscribe
            </DialogTrigger>
            <DialogContent>
                <DialogHeader>
                    <span className="absolute right-2 top-2 block h-6 w-6 bg-popover z-40" />
                    <DialogTitle>{isChoosingVendo ? "Choose a vendo" : "Insert Coins"}</DialogTitle>
                    <DialogDescription>
                        {isChoosingVendo
                            ? "Want to choose another vendo?"
                            : "Click done after inserting coins."}
                    </DialogDescription>
                </DialogHeader>
                {isChoosingVendo ? (
                    <div className="flex flex-col gap-2">
                        {vendoOptions.map(vendo => (
                            <Button
                                key={vendo.vendo_id}
                                type="button"
                                variant="outline"
                                className="w-full justify-start"
                                disabled={isSelectingVendo}
                                onClick={() => {
                                    const ws = wsRef.current;
                                    if (!ws || ws.readyState !== WebSocket.OPEN) return;
                                    setIsSelectingVendo(true);
                                    ws.send(JSON.stringify({
                                        type: "SELECT_VENDO",
                                        vendo_id: vendo.vendo_id
                                    }));
                                }}
                            >
                                {vendo.name}
                            </Button>
                        ))}
                        <Button
                            type="button"
                            variant="ghost"
                            className="w-full"
                            onClick={closeModal}
                        >
                            Cancel
                        </Button>
                    </div>
                ) : (
                    <div className="flex flex-col gap-3">
                        <Progress timeLeft={timeLeft} totalCoins={totalCoins} />

                        {lastVoucher && (
                            <div className="rounded-md border p-3 text-sm">
                                <p className="font-medium">{lastVoucher.length === 7 ? "Your coin recovery code" : "Your last voucher"}</p>
                                <p className="font-mono text-base">{lastVoucher}</p>
                                {isCheckingRecovery ? (
                                    <p className="mt-2 text-muted-foreground">
                                        Checking voucher recovery status...
                                    </p>
                                ) : recoveryStatus === true ? (
                                    <p className="mt-2">
                                        Your recovery code is saved. Keep it safe! You can use it to recover your remaining session time after the disconnect grace period.
                                    </p>
                                ) : recoveryStatus === false ? (
                                    <p className="mt-2">
                                        This recovery code is saved. You can use it to recover your remaining session time after disconnecting and waiting seven minutes.
                                    </p>
                                ) : null}
                            </div>
                        )}

                        <Button onClick={closeModal} className="w-full cursor-pointer hover:bg-primary/80" >
                            Done
                        </Button>
                    </div>
                )}
            </DialogContent>
        </Dialog>
    )
}

export default Coin;
