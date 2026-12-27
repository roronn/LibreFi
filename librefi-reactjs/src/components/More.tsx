import {
    FingerprintIcon,
    Router,
    Shuffle,
    SunMoonIcon,
} from "lucide-react";
import {
    Popover,
    PopoverContent,
    PopoverTrigger,
} from "../components/ui/popover";
import { useState, type ReactElement } from "react";
import {
    Drawer,
    DrawerContent,
    DrawerTrigger,
} from "../components/ui/drawer";
import {
    Table,
    TableBody,
    TableCaption,
    TableCell,
    TableHead,
    TableHeader,
    TableRow,
} from "../components/ui/table";
import type { UserType } from "../types/user";
import type { RateType } from "../types/rates";
import { formatSeconds } from "#lib/utils";
import { toggleTheme } from "#lib/theme";

type RatesResponse = {
    rows: RateType[];
    credit_validity_enabled: boolean;
    credit_validity_multiplier_tenths: number;
};

function formatPrice(price: number) {
    return new Intl.NumberFormat("en-PH", {
        style: "currency",
        currency: "PHP",
        maximumFractionDigits: 2,
    }).format(price);
}

function validitySeconds(rateSeconds: number, multiplierTenths: number) {
    const multiplied = Math.ceil((rateSeconds * multiplierTenths) / 10);
    return Math.max(multiplied, 86_400);
}

export function Price({ children }: { children: ReactElement }) {
    const [rates, setRates] = useState<RateType[] | null>(null);
    const [validityEnabled, setValidityEnabled] = useState(false);
    const [validityMultiplierTenths, setValidityMultiplierTenths] = useState(15);
    const [loading, setLoading] = useState(false);

    async function handleOpenChange(open: boolean) {
        if (!open) return;

        setLoading(true);
        try {
            const res = await fetch("/api/rates", { cache: "no-store" });
            if (!res.ok) throw new Error("Unable to load current rates.");

            const json: RatesResponse = await res.json();
            setRates([...json.rows].sort((a, b) =>
                a.rate.price - b.rate.price || a.id - b.id
            ));
            setValidityEnabled(Boolean(json.credit_validity_enabled));
            setValidityMultiplierTenths(
                Number.isFinite(json.credit_validity_multiplier_tenths)
                    ? json.credit_validity_multiplier_tenths
                    : 15
            );
        } catch {
            // Keep the last successfully loaded table visible if a refresh fails.
        } finally {
            setLoading(false);
        }
    }

    return (
        <Drawer onOpenChange={handleOpenChange}>
            <DrawerTrigger nativeButton={false} render={children}>
                Open Rates
            </DrawerTrigger>
            <DrawerContent className="flex items-center w-full p-4 sm:p-6">
                <div className="max-w-md min-w-0 w-full">
                    <Table>
                        <TableCaption>
                            {loading ? "Refreshing rates..." : "Current rates and validity."}
                        </TableCaption>
                        <TableHeader>
                            <TableRow>
                                <TableHead>Price</TableHead>
                                <TableHead>Time</TableHead>
                                <TableHead>Validity</TableHead>
                                <TableHead className="text-right">Max Users</TableHead>
                            </TableRow>
                        </TableHeader>
                        <TableBody>
                            {rates?.map((r) => (
                                <TableRow key={r.id}>
                                    <TableCell className="font-medium">
                                        {formatPrice(r.rate.price)}
                                    </TableCell>
                                    <TableCell>{formatSeconds(r.rate.time)}</TableCell>
                                    <TableCell>
                                        {validityEnabled
                                            ? formatSeconds(validitySeconds(r.rate.time, validityMultiplierTenths))
                                            : "∞"}
                                    </TableCell>
                                    <TableCell className="text-right">
                                        {r.rate.max_users ?? 1}
                                    </TableCell>
                                </TableRow>
                            ))}
                            {!loading && rates?.length === 0 && (
                                <TableRow>
                                    <TableCell colSpan={4} className="text-center text-muted-foreground">
                                        No rates available.
                                    </TableCell>
                                </TableRow>
                            )}
                        </TableBody>
                    </Table>
                </div>
            </DrawerContent>
        </Drawer>
    );
}

function More({ user, children }: { user: UserType | undefined, children: ReactElement }) {
    return (
        <Popover>
            <PopoverTrigger render={children}>
                Open Popover
            </PopoverTrigger>
            <PopoverContent className="p-0 w-48">
                <div>
                    <div className="p-2 font-semibold text-xs">Details</div>
                    <div className="p-3 flex gap-4 border-b border-t border-foreground/5">
                        <Router size="17" />
                        <span>{user?.ip}</span>
                    </div>
                    <div className="p-3 flex gap-4 border-b border-foreground/5">
                        <FingerprintIcon size="17" />
                        <span>{user?.mac}</span>
                    </div>

                    <div className="p-2 font-semibold text-xs">Actions</div>
                    <button onClick={toggleTheme} className="w-full text-left p-3 flex gap-4 border-b border-t border-foreground/5 cursor-pointer hover:bg-primary/5 transition-colors duration-75">
                        <SunMoonIcon size="17" />
                        <span className="grow">Toggle Theme</span>
                        <Shuffle size="17" className="mt-px" />
                    </button>
                </div>
            </PopoverContent>
        </Popover>
    );
}

export default More;
