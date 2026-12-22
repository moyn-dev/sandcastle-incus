import type { StatsRange } from '@/types/stats';

/** 1536 as `1.5 KiB`. */
export function bytes(n: number): string {
    const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
    let value = n;
    let unit = 0;
    while (value >= 1024 && unit < units.length - 1) {
        value /= 1024;
        unit += 1;
    }
    return `${value.toFixed(value < 10 && unit > 0 ? 1 : 0)} ${units[unit]}`;
}

export function rate(n: number): string {
    return `${bytes(n)}/s`;
}

export function percent(n: number | null): string {
    return n === null ? '–' : `${Math.round(n)}%`;
}

/** 1234 as 1.2k, 3456789 as 3.5M. */
export function compact(n: number): string {
    const short = (value: number, unit: string) => `${value.toFixed(value < 10 ? 1 : 0).replace(/\.0$/, '')}${unit}`;
    if (n < 1000) return String(Math.round(n));
    if (n < 1_000_000) return short(n / 1000, 'k');
    return short(n / 1_000_000, 'M');
}

/** A turn's cost: `$0.14`, and `$0.004` below a cent; `–` without a price. */
export function turnCost(usd: number | null): string {
    if (usd === null) return '–';
    return `$${usd.toFixed(usd < 0.01 ? 3 : 2)}`;
}

/** More than this many tokens of context is a large context (`metrics::LARGE_CONTEXT`). */
export const LARGE_CONTEXT = 200_000;

/** 900 as `15 min`, 7200 as `2 h`. */
export function stepLabel(seconds: number): string {
    if (seconds < 3600) return `${Math.round(seconds / 60)} min`;
    return `${Math.round(seconds / 3600)} h`;
}

export function rangeHref(path: string, range: StatsRange, keep: Record<string, string> = {}): string {
    return `${path}?${new URLSearchParams({ range, ...keep })}`;
}
