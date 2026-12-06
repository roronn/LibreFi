"use client";

import { useEffect, useState } from "react";
import NumberFlow, { NumberFlowGroup } from "@number-flow/react";
import type { UserType } from "../types/user";

type NumberTickerProps = {
    seconds: number;
    className?: string;
    showMonths?: boolean;
    showDays?: boolean;
    showHours?: boolean;
};

function NumberTicker({
    seconds,
    className,
    showMonths = true,
    showDays = true,
    showHours = true,
}: NumberTickerProps) {
    const SECONDS_IN_MINUTE = 60;
    const SECONDS_IN_HOUR = 3600;
    const SECONDS_IN_DAY = 86400;
    const SECONDS_IN_MONTH = 2592000;

    const mo = Math.floor(seconds / SECONDS_IN_MONTH);
    const d = Math.floor((seconds % SECONDS_IN_MONTH) / SECONDS_IN_DAY);
    const h = Math.floor((seconds % SECONDS_IN_DAY) / SECONDS_IN_HOUR);
    const m = Math.floor((seconds % SECONDS_IN_HOUR) / SECONDS_IN_MINUTE);
    const s = seconds % SECONDS_IN_MINUTE;

    // Cascading logic: Only show a segment if it's > 0 OR if a larger unit exists
    const displayMonths = showMonths && mo > 0;
    const displayDays = showDays && (displayMonths || d > 0);
    const displayHours = showHours && (displayDays || h > 0);

    const segmentsCount = 2 + (displayHours ? 1 : 0) + (displayDays ? 1 : 0) + (displayMonths ? 1 : 0);

    // Keep the complete timer within the available width on narrow browsers.
    let adaptiveTextSize = "text-[18cqw]";
    if (segmentsCount === 3) adaptiveTextSize = "text-[13cqw]";
    if (segmentsCount === 4) adaptiveTextSize = "text-[10cqw]";
    if (segmentsCount === 5) adaptiveTextSize = "text-[8cqw]";

    return (
        <div className={`${className} ${adaptiveTextSize} flex flex-nowrap items-center justify-center gap-[0.35em] w-full whitespace-nowrap` }>
            <NumberFlowGroup>
                {displayMonths && (
                    <>
                        <div>
                            <NumberFlow style={{ color: "var(--primary)" }} className="inline-block min-w-[2ch] text-center text-primary" value={mo} format={{ minimumIntegerDigits: 2 }} />
                            <div className="mt-[-1.5cqw] text-[2.6cqw] text-foreground/50 text-center pt-[1cqw] tracking-normal w-full">
                                <span>MONTH</span>
                            </div>
                        </div>
                        <div className="text-foreground/10 mt-[-4cqw]">:</div>
                    </>
                )}
                {displayDays && (
                    <>
                        <div>
                            <NumberFlow style={displayMonths ? undefined : { color: "var(--primary)" }} className={`inline-block min-w-[2ch] text-center ${displayMonths ? "text-foreground/90" : "text-primary/95"}`} value={d} format={{ minimumIntegerDigits: 2 }} />
                            <div className="mt-[-2cqw] text-[3cqw] text-foreground/50 text-center pt-[1cqw] tracking-normal w-full">
                                <span>DAY</span>
                            </div>
                        </div>
                        <div className="text-foreground/10 mt-[-6cqw]">:</div>
                    </>
                )}
                {displayHours && (
                    <>
                        <div>
                            <NumberFlow style={displayDays ? undefined : { color: "var(--primary)" }} className={`inline-block min-w-[2ch] text-center ${displayDays ? "text-foreground/90" : "text-primary/95"}`} value={h} format={{ minimumIntegerDigits: 2 }} />
                            <div className="mt-[-2cqw] text-[3cqw] text-foreground/50 text-center pt-[1cqw] tracking-normal w-full">
                                <span>HOUR</span>
                            </div>
                        </div>
                        <div className="text-foreground/10 mt-[-6cqw]">:</div>
                    </>
                )}
                {/* Minutes and seconds always display as the minimum format */}
                <div>
                    <NumberFlow style={displayHours ? undefined : { color: "var(--primary)" }} className={`inline-block min-w-[2ch] text-center ${displayHours ? "text-foreground/90" : "text-primary/95"}`} value={m} format={{ minimumIntegerDigits: 2 }} />
                    <div className="mt-[-2cqw] text-[3cqw] text-foreground/50 text-center pt-[1cqw] tracking-normal w-full">
                        <span>MIN</span>
                    </div>
                </div>
                <div className="text-foreground/10 mt-[-6cqw]">:</div>
                <div>
                    <NumberFlow className="inline-block min-w-[2ch] text-center text-foreground/70" value={s} format={{ minimumIntegerDigits: 2 }} />
                    <div className="mt-[-2cqw] text-[3cqw] text-foreground/50 text-center pt-[1cqw] tracking-normal w-full">
                        <span>SEC</span>
                    </div>
                </div>
            </NumberFlowGroup>
        </div>
    );
}

const Timer = ({ user }: { user: UserType | undefined }) => {
    const [sec, setSec] = useState(0);

    useEffect(() => {
        if (!user) {
            setSec(0);
            return;
        }

        // Anchor the countdown to a monotonic deadline instead of subtracting
        // one second per interval callback. Browsers can throttle intervals
        // in background tabs, which otherwise makes the displayed time drift.
        const remainingAtSync = Math.max(0, user.remaining_seconds);
        const deadline = performance.now() + remainingAtSync * 1000;

        setSec(remainingAtSync);

        if (user.paused || remainingAtSync === 0) return;

        const timer = window.setInterval(() => {
            const next = Math.max(
                0,
                Math.ceil((deadline - performance.now()) / 1000)
            );

            setSec((previous) => (previous === next ? previous : next));

            if (next === 0) {
                window.clearInterval(timer);
            }
        }, 1000);

        return () => window.clearInterval(timer);
    }, [user?.remaining_seconds, user?.now, user?.paused]);

    return (
        <div className="@container w-full flex justify-center">
            <NumberTicker
                seconds={sec}
                className="text-foreground font-semibold tabular-nums tracking-tighter"
            />
        </div>
    );
};

export default Timer;