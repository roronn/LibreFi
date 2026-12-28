import { adminQuery, formatSeconds } from "#lib/utils";
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from "../ui/table";
import { Button } from "../ui/button";
import { Trash2, Loader2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { useLocation } from "wouter";

interface UsersT {
    mac: string;
    session_id: string;
    name: string;
    ip: string;
    paused: boolean;
    remaining_seconds: number;
    voucher_codes: string[];
    devices: { ip: string | null; mac: string | null; active_key: boolean }[];
    active_device_keys: number;
}

function AdminUsers() {
    const [, setLocation] = useLocation();
    const [users, setUsers] = useState<UsersT[] | null>();
    const [page, setPage] = useState(1);
    const [totalPages, setTotalPages] = useState(1);
    const [deletingId, setDeletingId] = useState<string | null>(null);

    const getUsers = useCallback(async () => {
        const res = await fetch("/api/admin/users?payload=" + encodeURIComponent(adminQuery({ id: 1, page })));
        if (res.ok) {
            const json = await res.json();
            setUsers(json.users);
            setTotalPages(json.total_pages);
        } else {
            setLocation("/");
        }
    }, [page, setLocation]);

    useEffect(() => { void getUsers(); }, [getUsers]);

    async function deleteUser(user: UsersT) {
        const deviceDetails = user.devices?.length
            ? user.devices.map((device) => `IP: ${device.ip || "-"} / MAC: ${device.mac || "-"}${device.active_key ? " (active key)" : ""}`).join("\n")
            : "No registered device IP/MAC mapping";
        const voucherDetails = user.voucher_codes?.length ? user.voucher_codes.join(", ") : "None";
        const confirmation = [
            `Permanently delete session for ${user.name.trim() || user.mac}?`,
            `Session IP: ${user.ip || "-"}`,
            `Devices (active keys: ${user.active_device_keys || 0}):`,
            deviceDetails,
            `Vouchers: ${voucherDetails}`,
            "",
            "This revokes this session's browser/device access and releases any vendo reservation.",
            "This action cannot be undone.",
        ].join("\n");
        if (!window.confirm(confirmation)) return;
        setDeletingId(user.session_id);
        try {
            const response = await fetch("/api/admin/users", {
                method: "DELETE",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ session_id: user.session_id }),
            });
            const data = await response.json();
            if (!response.ok || !data.ok) throw new Error(data.error || `Delete failed (HTTP ${response.status})`);
            await getUsers();
        } catch (error) {
            window.alert(error instanceof Error ? error.message : "Could not delete user.");
        } finally {
            setDeletingId(null);
        }
    }

    return (
        <div>
            <div className="px-2">
                <Table>
                    {users?.length === 0 ? <TableCaption>No users found.</TableCaption> : null}
                    <TableHeader>
                        <TableRow>
                            <TableHead>Devices (IP / MAC)</TableHead>
                            <TableHead>Session IP</TableHead>
                            <TableHead>Name</TableHead>
                            <TableHead>Paused</TableHead>
                            <TableHead>Voucher</TableHead>
                            <TableHead className="text-right">Time Left</TableHead>
                            <TableHead className="text-right">Actions</TableHead>
                        </TableRow>
                    </TableHeader>
                    <TableBody>
                        {users?.map((user) => (
                            <TableRow key={user.session_id}>
                                <TableCell className="text-xs">
                                    {user.devices?.length ? (
                                        <div className="space-y-1">
                                            {user.devices.map((device, index) => (
                                                <div key={`${device.ip || ""}-${device.mac || ""}-${index}`}>
                                                    <div>{device.ip || "-"} / {device.mac || "-"}</div>
                                                    {device.active_key ? <span className="text-emerald-600">Active device key</span> : null}
                                                </div>
                                            ))}
                                            <div className="font-semibold">Active keys: {user.active_device_keys}</div>
                                        </div>
                                    ) : <span className="text-muted-foreground">No device mapping</span>}
                                </TableCell>
                                <TableCell className="text-sm">{user.ip}</TableCell>
                                <TableCell className="text-sm">{user.name.trim() === "" ? "_" : user.name}</TableCell>
                                <TableCell className="text-sm">{String(user.paused)}</TableCell>
                                <TableCell className="text-xs break-all">
                                    {user.voucher_codes?.length ? user.voucher_codes.join(", ") : "-"}
                                </TableCell>
                                <TableCell className="text-sm text-right tabular-nums">{formatSeconds(user.remaining_seconds)}</TableCell>
                                <TableCell className="text-right">
                                    <Button size="sm" variant="destructive" disabled={deletingId === user.session_id} onClick={() => void deleteUser(user)}>
                                        {deletingId === user.session_id ? <Loader2 className="mr-1 animate-spin" size={14} /> : <Trash2 className="mr-1" size={14} />}
                                        Delete
                                    </Button>
                                </TableCell>
                            </TableRow>
                        ))}
                    </TableBody>
                </Table>
                <div className="w-full flex justify-center">
                    <div className="flex items-center justify-between mt-4 px-2">
                        <Button variant="outline" size="sm" disabled={page <= 1} onClick={() => setPage((p) => Math.max(1, p - 1))}>Prev</Button>
                        <span className="text-sm text-muted-foreground font-medium">Page {page} of {totalPages}</span>
                        <Button variant="outline" size="sm" disabled={page >= totalPages} onClick={() => setPage((p) => Math.min(totalPages, p + 1))}>Next</Button>
                    </div>
                </div>
            </div>
        </div>
    );
}

export default AdminUsers;
