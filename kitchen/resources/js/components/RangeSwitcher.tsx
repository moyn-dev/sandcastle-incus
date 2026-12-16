import { Link } from '@inertiajs/react';

import { rangeHref } from '@/components/statsFormat';
import type { StatsRange } from '@/types/stats';

export default function RangeSwitcher({
    path,
    range,
    ranges,
}: {
    path: string;
    range: StatsRange;
    ranges: StatsRange[];
}) {
    return (
        <nav aria-label="Range" className="flex gap-3 text-sm">
            {ranges.map((r) =>
                r === range ? (
                    <strong key={r} aria-current="page">
                        {r}
                    </strong>
                ) : (
                    <Link key={r} href={rangeHref(path, r)} preserveScroll>
                        {r}
                    </Link>
                ),
            )}
        </nav>
    );
}
