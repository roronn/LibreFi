import {
    Popover,
    PopoverContent,
    PopoverTrigger,
} from "#components/ui/popover";
import { CheckCircle2, Loader2Icon, RefreshCw } from "lucide-react";
import { Label } from "../ui/label";
import { Input } from "../ui/input";
import { toast } from "../ui/toast";
import {
    Dialog,
    DialogContent,
    DialogHeader,
    DialogTitle,
} from "../ui/dialog";
import { useState } from "react";
import { formatSeconds } from "#lib/utils";
import { Button } from "../ui/button";
import type { RateType } from "../../types/rates";

function numericDurationPreview(days: string, hours: string, minutes: string) {
    const totalSeconds =
        (Number(days) || 0) * 86400 +
        (Number(hours) || 0) * 3600 +
        (Number(minutes) || 0) * 60;

    if (!Number.isSafeInteger(totalSeconds) || totalSeconds <= 0) return null;

    return (
        <p className="text-xs text-muted-foreground">
            Validity: {formatSeconds(totalSeconds, 0)}
        </p>
    );
}

type Voucher = {
    code: string;
    price: number;
    time: number;
    used: boolean;
    max_devices: number;
};

export default function CreateEditVoucher({
    getVouchers,
    btn,
}: {
    getVouchers: () => Promise<void>;
    btn: React.ReactElement;
}) {
    const [price, setPrice] = useState("20");
    const [days, setDays] = useState("");
    const [hours, setHours] = useState("");
    const [minutes, setMinutes] = useState("");
    const [quantity, setQuantity] = useState("10");
    const [maxDevices, setMaxDevices] = useState("1");
    const [loading, setLoading] = useState(false);
    const [open, setOpen] = useState(false);
    const [dialog, setDialog] = useState(false);
    const [batch, setBatch] = useState<Voucher[]>([]);
    const [mode, setMode] = useState<"choose" | "rates" | "manual">("choose");
    const [rates, setRates] = useState<RateType[]>([]);
    const [selectedRateId, setSelectedRateId] = useState("");
    const [refreshingRates, setRefreshingRates] = useState(false);

    async function refreshRates() {
        setRefreshingRates(true);
        try {
            const response = await fetch("/api/rates");
            if (!response.ok) throw new Error("Could not load configured rates.");
            const json = await response.json();
            const rows: RateType[] = Array.isArray(json.rows) ? json.rows : [];
            setRates(rows);
            const selectedRate = rows.find((rate) => String(rate.id) === selectedRateId);
            if (!selectedRate && selectedRateId) {
                setSelectedRateId("");
            }
            toast.success("Rates refreshed", { description: `${rows.length} configured rates available.`, position: "top-center" });
        } catch (error) {
            toast.error("Could not refresh rates", { description: error instanceof Error ? error.message : "Please try again.", position: "top-center" });
        } finally {
            setRefreshingRates(false);
        }
    }

    function chooseRate(rateId: string) {
        setSelectedRateId(rateId);
        const selected = rates.find((rate) => String(rate.id) === rateId);
        if (!selected) return;
        setPrice(String(selected.rate.price));
        setDays(String(Math.floor(selected.rate.time / 86400)));
        setHours(String(Math.floor((selected.rate.time % 86400) / 3600)));
        setMinutes(String(Math.floor((selected.rate.time % 3600) / 60)));
    }

    async function generateBatch() {
        if (mode === "rates" && !selectedRateId) {
            toast.error("Select a rate", { description: "Choose one of the configured rates before generating vouchers.", position: "top-center" });
            return;
        }
        const numericPrice = Number(price);
        const durationParts = [days, hours, minutes].map((value) =>
            value.trim() === "" ? 0 : Number(value)
        );
        const [numericDays, numericHours, numericMinutes] = durationParts;
        const numericTime =
            numericDays * 86400 + numericHours * 3600 + numericMinutes * 60;
        const numericQuantity = Number(quantity);
        const selectedRate = mode === "rates"
            ? rates.find((rate) => String(rate.id) === selectedRateId)
            : undefined;
        const numericMaxDevices = mode === "rates"
            ? Number(selectedRate?.rate.max_users)
            : Number(maxDevices);

        if (!Number.isFinite(numericPrice) || numericPrice <= 0) {
            toast.error("Invalid price", {
                description: "Enter a price greater than zero.",
                position: "top-center",
            });
            return;
        }

        if (
            durationParts.some((value) => !Number.isSafeInteger(value) || value < 0) ||
            numericTime <= 0 ||
            !Number.isSafeInteger(numericTime) ||
            numericTime > 4_294_967_295
        ) {
            toast.error("Invalid validity", {
                description:
                    "Enter a positive whole-number duration in days, hours, or minutes. The combined duration is too large.",
                position: "top-center",
            });
            return;
        }

        if (
            !Number.isInteger(numericQuantity) ||
            numericQuantity < 1 ||
            numericQuantity > 500
        ) {
            toast.error("Invalid quantity", {
                description: "Quantity must be between 1 and 500.",
                position: "top-center",
            });
            return;
        }

        if (!Number.isSafeInteger(numericMaxDevices) || numericMaxDevices < 1) {
            toast.error("Invalid maximum devices", {
                description: "Maximum devices must be a positive whole number.",
                position: "top-center",
            });
            return;
        }

        setLoading(true);

        try {
            const res = await fetch("/api/admin/vouchers", {
                method: "POST",
                headers: {
                    "Content-Type": "application/json",
                },
                body: JSON.stringify({ price: numericPrice, time: numericTime, quantity: numericQuantity, max_devices: numericMaxDevices }),
            });

            const json = await res.json();

            if (!res.ok || !json.ok || !Array.isArray(json.vouchers)) {
                throw new Error(json.error || "Voucher generation failed.");
            }

            const generated: Voucher[] = json.vouchers;

            if (generated.length !== numericQuantity) {
                throw new Error("The server returned an unexpected voucher count.");
            }

            setBatch(generated);
            setOpen(false);
            setDialog(true);

            toast.success("Voucher batch generated", {
                description: `${generated.length} vouchers created successfully.`,
                position: "top-center",
            });

            try {
                await getVouchers();
            } catch (refreshError) {
                console.error("Could not refresh voucher list:", refreshError);
            }
        } catch (error) {
            toast.error("Generation failed", {
                description:
                    error instanceof Error
                        ? error.message
                        : "Could not generate vouchers.",
                position: "top-center",
            });
        } finally {
            setLoading(false);
        }
    }


    return (
        <div>
            <Popover open={open} onOpenChange={setOpen}>
                <PopoverTrigger render={btn}>
                    <div aria-hidden="true" />
                </PopoverTrigger>

                <PopoverContent className="w-72 gap-0 p-0" align="end">
                    <div className="border-b p-3">
                        <h4 className="m-0 font-semibold">Generate Voucher Batch</h4>
                        <p className="text-muted-foreground text-sm">Create multiple vouchers at once.</p>
                    </div>

                    {mode === "choose" ? (
                        <div className="space-y-2 p-3">
                            <Button className="w-full" onClick={() => { setMode("rates"); void refreshRates(); }}>
                                Generate from Rates
                            </Button>
                            <Button variant="outline" className="w-full" onClick={() => setMode("manual")}>
                                Manual Entry
                            </Button>
                        </div>
                    ) : (
                        <>
                            <div className="flex items-center justify-between border-b px-3 py-2">
                                <Button size="xs" variant="ghost" onClick={() => setMode("choose")}>Back</Button>
                                {mode === "rates" ? (
                                    <Button size="xs" variant="outline" onClick={() => void refreshRates()} disabled={refreshingRates}>
                                        <RefreshCw size={14} className={refreshingRates ? "animate-spin" : ""} /> Refresh
                                    </Button>
                                ) : null}
                            </div>
                            <div className="space-y-3 p-3 pb-4">
                                {mode === "rates" ? (
                                    <div className="space-y-1.5">
                                        <Label>Configured rate</Label>
                                        <select
                                            className="h-9 w-full rounded-md border border-input bg-background px-3 text-sm"
                                            value={selectedRateId}
                                            onChange={(event) => chooseRate(event.target.value)}
                                        >
                                            <option value="">Select a rate</option>
                                            {rates.map((rate) => (
                                                <option key={rate.id} value={String(rate.id)}>
                                                    PHP {Number(rate.rate.price).toFixed(2)} — {formatSeconds(rate.rate.time, 0)} — Max devices: {rate.rate.max_users}
                                                </option>
                                            ))}
                                        </select>
                                        {rates.length === 0 ? <p className="text-xs text-muted-foreground">No configured rates found. Add a rate or use Manual Entry.</p> : null}
                                    </div>
                                ) : (
                                    <>
                                        <div className="space-y-1.5">
                                            <Label>Price</Label>
                                            <Input type="number" min="0.01" step="0.01" value={price} onChange={(e) => setPrice(e.target.value)} />
                                        </div>
                                        <div className="space-y-1.5">
                                            <Label>Voucher validity</Label>
                                            <div className="grid grid-cols-3 gap-2">
                                                <div className="space-y-1"><Label className="text-xs text-muted-foreground">Days</Label><Input type="number" min="0" step="1" value={days} onChange={(e) => setDays(e.target.value)} /></div>
                                                <div className="space-y-1"><Label className="text-xs text-muted-foreground">Hours</Label><Input type="number" min="0" step="1" value={hours} onChange={(e) => setHours(e.target.value)} /></div>
                                                <div className="space-y-1"><Label className="text-xs text-muted-foreground">Minutes</Label><Input type="number" min="0" step="1" value={minutes} onChange={(e) => setMinutes(e.target.value)} /></div>
                                            </div>
                                            {numericDurationPreview(days, hours, minutes)}
                                        </div>
                                    </>
                                )}

                                {mode === "rates" && selectedRateId ? (
                                    <p className="text-xs text-muted-foreground">Price, validity, and maximum devices use the selected rate (Max Users: {rates.find((rate) => String(rate.id) === selectedRateId)?.rate.max_users ?? 1}).</p>
                                ) : null}

                                {mode === "manual" ? (
                                    <div className="space-y-1.5">
                                        <Label>Maximum devices</Label>
                                        <Input type="number" min="1" step="1" value={maxDevices} onChange={(e) => setMaxDevices(e.target.value)} />
                                    </div>
                                ) : null}

                                <div className="space-y-1.5">
                                    <Label>Quantity (1–500)</Label>
                                    <Input type="number" min="1" max="500" step="1" value={quantity} onChange={(e) => setQuantity(e.target.value)} />
                                </div>
                            </div>
                            <div className="p-2">
                                <Button onClick={generateBatch} disabled={loading || (mode === "rates" && !selectedRateId)} className="w-full">
                                    Generate Batch
                                    {loading ? <Loader2Icon className="animate-spin" /> : null}
                                </Button>
                            </div>
                        </>
                    )}
                </PopoverContent>
            </Popover>

            <Dialog open={dialog} onOpenChange={setDialog}>
                <DialogContent>
                    <DialogHeader>
                        <DialogTitle className="flex items-center justify-center gap-2 text-primary">
                            <CheckCircle2 size={24} />
                            Batch Generated
                        </DialogTitle>

                        <p className="text-center text-muted-foreground">
                            {batch.length} vouchers were generated successfully.
                        </p>

                        <div className="max-h-52 overflow-y-auto rounded-lg border p-3">
                            {batch.map((voucher) => (
                                <div
                                    key={voucher.code}
                                    className="flex justify-between gap-3 border-b py-1.5 last:border-0"
                                >
                                    <span className="font-mono font-bold">
                                        {voucher.code}
                                    </span>
                                    <span className="text-right text-muted-foreground">
                                        <span className="block">PHP {Number(voucher.price).toFixed(2)}</span>
                                        <span className="block text-xs">Maximum Devices: {voucher.max_devices ?? 1}</span>
                                    </span>
                                </div>
                            ))}
                        </div>

                    </DialogHeader>
                </DialogContent>
            </Dialog>
        </div>
    );
}
