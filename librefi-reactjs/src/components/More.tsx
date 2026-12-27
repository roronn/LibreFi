import { FingerprintIcon, Router, Shuffle, SunMoonIcon } from "lucide-react";
import { Popover, PopoverContent, PopoverTrigger } from "../components/ui/popover";
import { useCallback, useState, type ReactElement } from "react";
import { Drawer, DrawerContent, DrawerTrigger } from "../components/ui/drawer";
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from "../components/ui/table";
import type { UserType } from "../types/user";
import type { RateType } from "../types/rates";
import { formatSeconds } from "#lib/utils";
import { toggleTheme } from "#lib/theme";

type RatesResponse = { rows: RateType[]; credit_validity_enabled: boolean; credit_validity_multiplier_tenths: number };

function validitySeconds(rateSeconds: number, multiplierTenths: number) {
    return Math.max(Math.ceil((rateSeconds * multiplierTenths) / 10), 86400);
}

export function Price({ children }: { children: ReactElement }) {
    const [rates, setRates] = useState<RateType[]>();
    const [validityEnabled, setValidityEnabled] = useState(false);
    const [validityMultiplierTenths, setValidityMultiplierTenths] = useState(15);
    const getRates = useCallback(async () => {
        try {
            const res = await fetch("/api/rates", { cache: "no-store" });
            if (!res.ok) return;
            const json: RatesResponse = await res.json();
            setRates(json.rows);
            setValidityEnabled(json.credit_validity_enabled);
            setValidityMultiplierTenths(json.credit_validity_multiplier_tenths);
        } catch { /* Retain the last successful response if temporarily offline. */ }
    }, []);

    return (
        <Drawer onOpenChange={(open) => { if (open) void getRates(); }}>
            <DrawerTrigger nativeButton={false} render={children}>Open Rates</DrawerTrigger>
            <DrawerContent className="flex items-center w-full p-6">
                <div className="max-w-md min-w-xs w-full">
                    <Table>
                        <TableCaption>A list of rates.</TableCaption>
                        <TableHeader>
                            <TableRow>
                                <TableHead>Price</TableHead><TableHead>Time</TableHead>
                                <TableHead>Validity</TableHead><TableHead className="text-right">Max Users</TableHead>
                            </TableRow>
                        </TableHeader>
                        <TableBody>
                            {rates && [...rates].sort((a, b) => a.rate.price - b.rate.price || a.id - b.id).map((r) => (
                                <TableRow key={r.id}>
                                    <TableCell className="font-medium">{new Intl.NumberFormat("en-PH", { style: "currency", currency: "PHP", maximumFractionDigits: 2 }).format(r.rate.price)}</TableCell>
                                    <TableCell>{formatSeconds(r.rate.time)}</TableCell>
                                    <TableCell>{validityEnabled ? formatSeconds(validitySeconds(r.rate.time, validityMultiplierTenths)) : "∞"}</TableCell>
                                    <TableCell className="text-right">{r.rate.max_users ?? 1}</TableCell>
                                </TableRow>
                            ))}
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
            <PopoverTrigger render={children}>Open Popover</PopoverTrigger>
            <PopoverContent className="p-0 w-48">
                <div>
                    <div className="p-2 font-semibold text-xs">Details</div>
                    <div className="p-3 flex gap-4 border-b border-t border-foreground/5"><Router size="17" /><span>{user?.ip}</span></div>
                    <div className="p-3 flex gap-4 border-b border-foreground/5"><FingerprintIcon size="17" /><span>{user?.mac}</span></div>
                    <div className="p-2 font-semibold text-xs">Actions</div>
                    <button onClick={toggleTheme} className="w-full text-left p-3 flex gap-4 border-b border-t border-foreground/5 cursor-pointer hover:bg-primary/5 transition-colors duration-75"><SunMoonIcon size="17" /><span className="grow">Toggle Theme</span><Shuffle size="17" className="mt-px" /></button>
                </div>
            </PopoverContent>
        </Popover>
    );
}
export default More;
