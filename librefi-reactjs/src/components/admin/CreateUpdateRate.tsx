import {
    Popover,
    PopoverContent,
    PopoverTrigger,
} from "../ui/popover"
import { CheckCircle2, Loader2Icon } from "lucide-react";
import { Label } from "../ui/label";
import { Input } from "../ui/input";
import { toast } from "../ui/toast";
import {
    Dialog,
    DialogContent,
    DialogHeader,
    DialogTitle,
} from "../ui/dialog"
import { useEffect, useState } from "react";
import { Button } from "../ui/button";

type RateFields = {
    price: number;
    days: string;
    hours: string;
    minutes: string;
    max_users: number;
};

function durationInSeconds(days: string, hours: string, minutes: string) {
    return Number(days || 0) * 86400 +
        Number(hours || 0) * 3600 +
        Number(minutes || 0) * 60;
}

function formatDuration(seconds: number) {
    const days = Math.floor(seconds / 86400);
    const hours = Math.floor((seconds % 86400) / 3600);
    const minutes = Math.floor((seconds % 3600) / 60);
    return [days ? `${days}d` : "", hours ? `${hours}h` : "", minutes ? `${minutes}m` : ""]
        .filter(Boolean).join(" ") || "0 minutes";
}

export default function CreateUpdateRate({ getRates, id, price, time, maxUsers, btn }: {
    getRates: () => Promise<void>,
    id?: number,
    price?: number,
    time?: number,
    maxUsers?: number,
    btn: React.ReactElement
}) {
    const [fields, setFields] = useState<RateFields>();
    const [loading, setLoading] = useState(false);
    const [open, setOpen] = useState(false);
    const [dialog, setDialog] = useState(false);

    useEffect(() => {
        const seconds = time ?? 0;
        setFields({
            price: price ?? 0,
            days: String(Math.floor(seconds / 86400)),
            hours: String(Math.floor((seconds % 86400) / 3600)),
            minutes: String(Math.floor((seconds % 3600) / 60)),
            max_users: maxUsers ?? 1,
        });
    }, [price, time, maxUsers]);

    async function updateEdit() {
        if (!fields) return;

        const totalSeconds = durationInSeconds(fields.days, fields.hours, fields.minutes);
        if (!Number.isFinite(fields.price) || fields.price <= 0 ||
            [fields.days, fields.hours, fields.minutes].some(value => !Number.isSafeInteger(Number(value)) || Number(value) < 0) ||
            !Number.isSafeInteger(totalSeconds) || totalSeconds <= 0 || totalSeconds > 4_294_967_295 ||
            !Number.isInteger(fields.max_users) || fields.max_users < 1 || fields.max_users > 3) {
            toast.error("Invalid rate", {
                description: "Enter a price greater than zero, a positive duration, and a maximum users value from 1 to 3.",
                position: "top-center"
            });
            return;
        }

        setLoading(true);
        try {
            const payload = id
                ? { id, price: fields.price, time: totalSeconds, max_users: fields.max_users }
                : { price: fields.price, time: totalSeconds, max_users: fields.max_users };
            const res = await fetch("/api/admin/rates", {
                method: id ? "PUT" : "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify(payload)
            });
            if (res.ok) {
                toast.success("Success", {
                    description: id ? "Rate updated successfully." : "Rate created successfully.",
                    position: "top-center"
                });
                setOpen(false);
                if (!id) setDialog(true);
                await getRates();
            } else {
                const body = await res.json().catch(() => null);
                toast.error("Error", {
                    description: body?.error || (id ? "Failed to update rate." : "Failed to create rate."),
                    position: "top-center"
                });
            }
        } catch {
            toast.error("Error", {
                description: "Could not save the rate. Please try again.",
                position: "top-center"
            });
        } finally {
            setLoading(false);
        }
    }

    const previewSeconds = fields
        ? durationInSeconds(fields.days, fields.hours, fields.minutes)
        : 0;

    return (
        <div>
            <Popover open={open} onOpenChange={setOpen}>
                <PopoverTrigger render={btn}>
                    <div aria-hidden="true" />
                </PopoverTrigger>
                <PopoverContent className="w-72 gap-0 p-0" align="end">
                    <div className="border-b p-3">
                        <h4 className="m-0 font-semibold">{id ? "Edit Rate" : "New Rate"}</h4>
                        <p className="text-muted-foreground">{id ? "View and update rate details." : "Create a new rate"}</p>
                    </div>
                    <div className="space-y-3 p-3 pb-4">
                        <div className="space-y-1.5">
                            <Label>Price</Label>
                            <Input type="number" min="0.01" step="0.01" placeholder="E.g 20" onChange={(e) => fields && setFields({ ...fields, price: Number(e.target.value) })} value={fields?.price ?? ""} />
                        </div>
                        <div className="space-y-1.5">
                            <Label>Time</Label>
                            <div className="grid grid-cols-3 gap-2">
                                <div className="space-y-1">
                                    <Label className="text-xs text-muted-foreground">Days</Label>
                                    <Input type="number" min="0" step="1" value={fields?.days ?? "0"} onChange={(e) => fields && setFields({ ...fields, days: e.target.value })} />
                                </div>
                                <div className="space-y-1">
                                    <Label className="text-xs text-muted-foreground">Hours</Label>
                                    <Input type="number" min="0" step="1" value={fields?.hours ?? "0"} onChange={(e) => fields && setFields({ ...fields, hours: e.target.value })} />
                                </div>
                                <div className="space-y-1">
                                    <Label className="text-xs text-muted-foreground">Minutes</Label>
                                    <Input type="number" min="0" step="1" value={fields?.minutes ?? "0"} onChange={(e) => fields && setFields({ ...fields, minutes: e.target.value })} />
                                </div>
                            </div>
                            <p className="text-xs text-muted-foreground">{formatDuration(previewSeconds)}</p>
                        </div>
                        <div className="space-y-1.5">
                            <Label>Maximum Users (display only)</Label>
                            <Input
                                type="number"
                                min="1"
                                max="3"
                                step="1"
                                value={fields?.max_users ?? 1}
                                onChange={(e) => fields && setFields({ ...fields, max_users: Number(e.target.value) })}
                            />
                            <p className="text-xs text-muted-foreground">
                                Informational only. This does not change the voucher's actual device limit.
                            </p>
                        </div>
                    </div>

                    <div className="p-2 w-full">
                        <Button onClick={updateEdit} disabled={loading || !fields} className="w-full">{id ? "Update" : "Create"} {loading ? <Loader2Icon className="animate-spin" /> : <></>}</Button>
                    </div>
                </PopoverContent>
            </Popover>

            <Dialog open={dialog} onOpenChange={setDialog}>
                <DialogContent>
                    <DialogHeader>
                        <DialogTitle className="p-4 pb-0 flex justify-center text-primary"><CheckCircle2 size={40} /></DialogTitle>
                        <h1 className="text-center font-semibold text-xl py-2">Success</h1>
                        <p className="text-center text-foreground/60">
                            Your new rate has been created successfully.
                        </p>
                    </DialogHeader>
                </DialogContent>
            </Dialog>
        </div>
    )
}
