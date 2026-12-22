import useNow from '@/hooks/useNow';

/** 38 as `38s`, 412 as `6m 52s`, 5200 as `1h 26m`, 200000 as `2d 7h`. */
export function duration(seconds: number): string {
    const s = Math.max(0, Math.floor(seconds));
    if (s < 60) return `${s}s`;
    if (s < 3600) return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, '0')}s`;
    if (s < 86_400) return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
    return `${Math.floor(s / 86_400)}d ${Math.floor((s % 86_400) / 3600)}h`;
}

/** How long ago `at` was, ticking, with the full date and time on hover. */
export default function Age({ at }: { at: string }) {
    const now = useNow();
    const date = new Date(at);

    return (
        <time dateTime={at} title={date.toLocaleString()} className="tabular-nums">
            {duration((now - date.getTime()) / 1000)}
        </time>
    );
}
