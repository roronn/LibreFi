import { useEffect, useState, type ReactElement } from "react";
import { Input } from "./ui/input";
import { Button } from "./ui/button";
import {
    Dialog,
    DialogTrigger,
    DialogContent,
    DialogHeader,
    DialogTitle,
    DialogDescription
} from "../components/ui/dialog";
import { toast } from "./ui/toast";
import { CustomerIdentityHttpError, joinCustomerSession } from "#lib/customerIdentity";

function Voucher({
    onRedeemed,
    children,
    open,
    onOpenChange,
    vendoOfflineNotice = false
}: {
    onRedeemed: (browserToken?: string, redeemedCode?: string, preserveCustomerKey?: boolean) => void | Promise<void>;
    children: ReactElement;
    open?: boolean;
    onOpenChange?: (open: boolean) => void;
    vendoOfflineNotice?: boolean;
}) {
    const [internalOpen, setInternalOpen] = useState(false);
    const isOpen = open ?? internalOpen;
    const [isRedeeming, setIsRedeeming] = useState(false);
    const [code, setCode] = useState("");
    const [lastVoucher, setLastVoucher] = useState("");
    const [, setRecoveryStatus] = useState<boolean | null>(null);
    const [isCheckingRecovery, setIsCheckingRecovery] = useState(false);
    const [cooldownSeconds, setCooldownSeconds] = useState(0);

    useEffect(() => {
        if (cooldownSeconds <= 0) return;
        const timer = window.setTimeout(() => {
            setCooldownSeconds(current => Math.max(0, current - 1));
        }, 1000);
        return () => window.clearTimeout(timer);
    }, [cooldownSeconds]);

    function handleOpenChange(nextOpen: boolean) {
        if (open === undefined) setInternalOpen(nextOpen);
        onOpenChange?.(nextOpen);
    }

    function closeDialog() {
        handleOpenChange(false);
    }

    useEffect(() => {
        if (!isOpen) return;

        let cancelled = false;
        async function loadRecoveryStatus() {
        const savedVoucher = localStorage.getItem("librefi_last_voucher") || "";
        setLastVoucher("");
        setRecoveryStatus(null);

        if (!savedVoucher) return;

        setIsCheckingRecovery(true);

        try {
            const res = await fetch("/api/voucher/recovery-status", {
                method: "POST",
                headers: {
                    "Content-Type": "application/json"
                },
                body: JSON.stringify({
                    code: savedVoucher,
                    browser_token: localStorage.getItem("librefi_browser_token")
                })
            });

            if (res.status === 429) {
                let retryAfterSeconds = 7;
                try {
                    const errorData = await res.json() as {
                        retry_after_seconds?: number;
                    };
                    if (typeof errorData.retry_after_seconds === "number") {
                        retryAfterSeconds = Math.max(1, Math.ceil(errorData.retry_after_seconds));
                    }
                } catch {
                    // Use the backend's documented default cooldown when the
                    // response does not contain a readable retry interval.
                }

                if (!cancelled) setCooldownSeconds(retryAfterSeconds);
                return;
            }

            if (!res.ok) return;

            const json = await res.json();
            const status = typeof json.status === "string" ? json.status : null;

            if (json.recoverable === true || status === "pending") {
                setLastVoucher(savedVoucher);
                setRecoveryStatus(json.recoverable === true);
            } else if (["invalid", "superseded"].includes(status || "")) {
                localStorage.removeItem("librefi_last_voucher");
                setLastVoucher("");
                setRecoveryStatus(false);
            } else if (json.recoverable === false) {
                // Older backend responses cannot distinguish pending from
                // invalid, so preserve the voucher rather than lose recovery.
                setLastVoucher(savedVoucher);
                setRecoveryStatus(false);
            }
        } catch {
            // Keep the voucher in localStorage, but do not display it until
            // the backend can confirm its current status.
        } finally {
            if (!cancelled) setIsCheckingRecovery(false);
        }
        }
        void loadRecoveryStatus();
        return () => {
            cancelled = true;
        };
    }, [isOpen]);

    async function handleRedeem() {
        const redeemRequest = async () => {
            setIsRedeeming(true);

            try {
                const normalizedCode = code.replace(/\s/g, "").toLowerCase();
                const res = await fetch("/api/redeem", {
                    method: "POST",
                    headers: {
                        "Content-Type": "application/json"
                    },
                    body: JSON.stringify({
                        code: normalizedCode,
                        browser_token: localStorage.getItem("librefi_browser_token")
                    })
                });

                if (!res.ok) {
                    let serverErrorMessage = "Failed to update status";
                    let serverErrorCode = "";

                    let retryAfterSeconds = 0;
                    try {
                        const errorData = await res.json() as {
                            error?: string;
                            code?: string;
                            retry_after_seconds?: number;
                        };
                        serverErrorMessage = errorData.error || serverErrorMessage;
                        serverErrorCode = typeof errorData.code === "string" ? errorData.code : "";
                        retryAfterSeconds = typeof errorData.retry_after_seconds === "number"
                            ? Math.max(1, Math.ceil(errorData.retry_after_seconds))
                            : 0;
                    } catch {
                        const textError = await res.text();
                        if (textError) serverErrorMessage = textError;
                    }

                    if (res.status === 429) {
                        const seconds = retryAfterSeconds || 7;
                        setCooldownSeconds(seconds);
                        throw new Error(
                            `Too many attempts. Please try again in ${seconds} seconds.`
                        );
                    }

                    // Single-device legacy recovery may still require its
                    // disconnect grace. Do not reinterpret that rejection as a
                    // request to enroll a different physical device.
                    if (/Voucher recovery requires a disconnected session|Voucher recovery grace period has not elapsed|session is still connected|disconnect grace period has not elapsed/i.test(serverErrorMessage)) {
                        throw new Error(serverErrorMessage);
                    }

                    // The backend explicitly identifies a valid, current
                    // multi-device retail voucher that must use signed device
                    // enrollment. Keep the narrow legacy message fallback for
                    // compatibility with an older backend during deployment.
                    const isRetailVoucher = /^[a-z0-9]{6}$/.test(normalizedCode);
                    const legacyJoinRequired =
                        /this voucher can only recover the session from its originally registered device|voucher recovery is only available from the originally registered device|original device association could not be verified|registered device identity could not be verified/i.test(serverErrorMessage);
                    if (
                        isRetailVoucher &&
                        (serverErrorCode === "DEVICE_JOIN_REQUIRED" || legacyJoinRequired)
                    ) {
                        try {
                            const joinedBrowserToken = await joinCustomerSession(normalizedCode);
                            await onRedeemed(joinedBrowserToken, normalizedCode, true);
                            setCode("");
                            closeDialog();
                            return;
                        } catch (joinError) {
                            if (
                                joinError instanceof CustomerIdentityHttpError &&
                                joinError.status === 429
                            ) {
                                const seconds = joinError.retryAfterSeconds || 7;
                                setCooldownSeconds(seconds);
                                throw new Error(
                                    `Too many attempts. Please try again in ${seconds} seconds.`,
                                    { cause: joinError }
                                );
                            }
                            throw joinError instanceof Error
                                ? joinError
                                : new Error(serverErrorMessage);
                        }
                    }
                    throw new Error(serverErrorMessage);
                }

                const json = await res.json();

                await onRedeemed(
                    typeof json.browser_token === "string" ? json.browser_token : undefined,
                    normalizedCode,
                    json.recovered === true
                );

                setCode("");
                closeDialog();
            } finally {
                setIsRedeeming(false);
            }
        };

        toast.promise(
            redeemRequest(),
            {
                loading: {
                    title: "Processing...",
                    description: "Please wait while we process your voucher."
                },
                success: {
                    title: "Success",
                    description: "Voucher applied successfully."
                },
                error: (err) => ({
                    title: "Update failed",
                    description: err instanceof Error ? err.message : "Something went wrong."
                })
            },
            { position: "top-center" }
        );
    }

    return (
        <>
            <Dialog open={isOpen} onOpenChange={handleOpenChange}>
                <DialogTrigger render={children}>
                    Subscribe
                </DialogTrigger>
                <DialogContent>
                    <DialogHeader className="text-left">
                        {vendoOfflineNotice && (
                            <p className="mb-2 text-left text-sm font-semibold text-yellow-400">
                                Vendo offline. Buy a voucher instead
                            </p>
                        )}
                        {!vendoOfflineNotice && (
                            <>
                                <DialogTitle>Redeem voucher</DialogTitle>
                                <DialogDescription>
                                    Enter your voucher code and click redeem.
                                </DialogDescription>
                            </>
                        )}
                    </DialogHeader>

                    <div className="flex flex-col gap-3">
                        {lastVoucher && (
                            <div className="rounded-md border p-3 text-sm">
                                <p className="font-medium">{lastVoucher.length === 7 ? "Your coin recovery code" : "Your last voucher"}</p>
                                <p className="mt-1 break-all font-mono text-lg">{lastVoucher}</p>

                                {isCheckingRecovery && (
                                    <p className="mt-2 text-muted-foreground">
                                        Checking voucher recovery...
                                    </p>
                                )}

                                <p className="mt-2">
                                    This recovery code is saved for session recovery. You can recover your remaining session time if you get disconnected.
                                </p>
                            </div>
                        )}

                        {cooldownSeconds > 0 && (
                            <p role="status" className="text-sm text-amber-600">
                                Too many attempts. Try again in {cooldownSeconds} seconds.
                            </p>
                        )}

                        <Input
                            onChange={(e) => setCode(e.target.value.replace(/\s/g, ""))}
                            value={code}
                            type="text"
                            placeholder="Enter voucher code"
                            className="h-9"
                        />

                        <Button
                            disabled={isRedeeming || cooldownSeconds > 0 || !code.trim()}
                            onClick={handleRedeem}
                            className="w-full cursor-pointer hover:bg-primary/80"
                        >
                            Redeem
                        </Button>

                        <Button
                            onClick={closeDialog}
                            variant="ghost"
                            className="w-full cursor-pointer -mt-2"
                        >
                            Cancel
                        </Button>
                    </div>
                </DialogContent>
            </Dialog>
        </>
    );
}

export default Voucher;