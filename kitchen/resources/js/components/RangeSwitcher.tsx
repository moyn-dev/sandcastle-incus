import { Link } from '@inertiajs/react';

import { rangeHref } from '@/components/statsFormat';
import type { StatsRange } from '@/types/stats';

export default function RangeSwitcher({
    path,
    range,
    ranges,
    keep = {},
}: {
    path: string;
    range: StatsRange;
    ranges: StatsRange[];
    /** What else stays in the query string. */
    keep?: Record<string, string>;
}) {
    return (
        <nav aria-label="Range" className="flex gap-3 text-sm">
            {ranges.map((r) =>
                r === range ? (
                    <strong key={r} aria-current="page">
                        {r}
                    </strong>
                ) : (
                    <Link key={r} href={rangeHref(path, r, keep)} preserveScroll>
                        {r}
                    </Link>
                ),
            )}
        </nav>
    );
}
