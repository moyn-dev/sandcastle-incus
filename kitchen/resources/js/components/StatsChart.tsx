import { useId, type ReactNode } from 'react';

const W = 600;
const H = 120;

/** Colours for series, picked by position. */
const PALETTE = ['#6366f1', '#10b981', '#f59e0b', '#ec4899', '#06b6d4', '#8b5cf6', '#84cc16', '#ef4444'];

export function color(index: number): string {
    return PALETTE[index % PALETTE.length];
}

export interface LineSeries {
    name: string;
    values: (number | null)[];
    color?: string;
}

interface Common {
    /** One timestamp per bucket, for the hover text. */
    times: string[];
    format: (n: number) => string;
    label: string;
}

function hover(time: string, parts: string[]): string {
    return `${new Date(time).toLocaleString([], { dateStyle: 'short', timeStyle: 'short' })}: ${parts.join(', ')}`;
}

function Frame({ label, top, children }: { label: string; top: string; children: ReactNode }) {
    return (
        <div className="relative">
            <span className="absolute top-0 left-0 text-[10px] text-muted tabular-nums">{top}</span>
            <svg
                viewBox={`0 0 ${W} ${H}`}
                preserveAspectRatio="none"
                role="img"
                aria-label={label}
                className="h-28 w-full overflow-visible"
            >
                <line
                    x1={0}
                    x2={W}
                    y1={H}
                    y2={H}
                    className="stroke-border"
                    strokeWidth={1}
                    vectorEffect="non-scaling-stroke"
                />
                {children}
            </svg>
        </div>
    );
}

/** Lines on a scale from 0, with a gap wherever a value is `null`, and an optional min-max band. */
export function LineChart({
    series,
    band,
    max: fixedMax,
    limit,
    times,
    format,
    label,
}: Common & {
    series: LineSeries[];
    band?: { min: (number | null)[]; max: (number | null)[] };
    /** A floor for the top of the scale, such as 100 for a percentage. */
    max?: number;
    /** A horizontal reference line, such as the memory limit. */
    limit?: number | null;
}) {
    const all = [...series.flatMap((s) => s.values), ...(band?.max ?? []), ...(limit ? [limit] : [])].filter(
        (v): v is number => v !== null,
    );
    const top = Math.max(fixedMax ?? 0, ...all, 1);
    const n = times.length;
    const x = (i: number) => (n > 1 ? (i / (n - 1)) * W : W / 2);
    const y = (v: number) => H - (Math.min(Math.max(v, 0), top) / top) * H;

    const path = (values: (number | null)[]) => {
        let d = '';
        let drawing = false;
        values.forEach((v, i) => {
            if (v === null) {
                drawing = false;
                return;
            }
            d += `${drawing ? 'L' : 'M'}${x(i).toFixed(1)},${y(v).toFixed(1)}`;
            drawing = true;
        });
        return d;
    };

    // The band is one polygon per run of buckets that have both ends.
    const polygons: string[] = [];
    if (band) {
        let run: number[] = [];
        const flush = () => {
            if (run.length) {
                const upper = run.map((i) => `${x(i).toFixed(1)},${y(band.max[i] as number).toFixed(1)}`);
                const lower = [...run]
                    .reverse()
                    .map((i) => `${x(i).toFixed(1)},${y(band.min[i] as number).toFixed(1)}`);
                polygons.push(`${upper.join(' ')} ${lower.join(' ')}`);
            }
            run = [];
        };
        band.min.forEach((lo, i) => (lo === null || band.max[i] === null ? flush() : run.push(i)));
        flush();
    }

    const width = n > 1 ? W / (n - 1) : W;
    return (
        <Frame label={label} top={format(top)}>
            {polygons.map((points, i) => (
                <polygon key={i} points={points} fill="currentColor" className="text-accent/20" />
            ))}
            {limit ? (
                <line
                    x1={0}
                    x2={W}
                    y1={y(limit)}
                    y2={y(limit)}
                    className="stroke-bad"
                    strokeDasharray="4 3"
                    strokeWidth={1}
                    vectorEffect="non-scaling-stroke"
                />
            ) : null}
            {series.map((s, i) => (
                <path
                    key={s.name}
                    d={path(s.values)}
                    fill="none"
                    stroke={s.color ?? color(i)}
                    strokeWidth={1.5}
                    strokeLinejoin="round"
                    vectorEffect="non-scaling-stroke"
                />
            ))}
            {times.map((t, i) => (
                <rect key={t} x={x(i) - width / 2} y={0} width={width} height={H} fill="transparent">
                    <title>
                        {hover(
                            t,
                            series.map(
                                (s) => `${s.name} ${s.values[i] === null ? 'no data' : format(s.values[i] as number)}`,
                            ),
                        )}
                    </title>
                </rect>
            ))}
        </Frame>
    );
}

/** One stacked bar per bucket. A bucket without data (`null`) is left empty. */
export function StackedBars({
    stacks,
    names,
    times,
    format,
    label,
}: Common & {
    /** Per bucket, a value for each name, or `null` for no data. */
    stacks: (Record<string, number> | null)[];
    names: string[];
}) {
    const id = useId();
    const totals = stacks.map((s) => (s ? Object.values(s).reduce((a, b) => a + b, 0) : 0));
    const top = Math.max(1, ...totals);
    const slot = W / Math.max(stacks.length, 1);
    return (
        <Frame label={label} top={format(top)}>
            {stacks.map((stack, i) => {
                let base = H;
                return (
                    <g key={`${id}${i}`}>
                        {stack &&
                            names.map((name, k) => {
                                const v = stack[name] ?? 0;
                                if (v <= 0) return null;
                                const h = (v / top) * H;
                                base -= h;
                                return (
                                    <rect
                                        key={name}
                                        x={i * slot + slot * 0.1}
                                        y={base}
                                        width={slot * 0.8}
                                        height={h}
                                        fill={color(k)}
                                    />
                                );
                            })}
                        <rect x={i * slot} y={0} width={slot} height={H} fill="transparent">
                            <title>
                                {stack
                                    ? hover(times[i], [
                                          `${format(totals[i])} total`,
                                          ...names.filter((m) => stack[m]).map((m) => `${m} ${format(stack[m])}`),
                                      ])
                                    : hover(times[i], ['no data'])}
                            </title>
                        </rect>
                    </g>
                );
            })}
        </Frame>
    );
}

export function Legend({ items }: { items: { name: string; color: string }[] }) {
    return (
        <ul className="m-0 flex list-none flex-wrap gap-x-3 gap-y-1 p-0 text-xs text-muted">
            {items.map((item) => (
                <li key={item.name} className="flex items-center gap-1">
                    <span className="inline-block size-2 rounded-sm" style={{ background: item.color }} />
                    {item.name}
                </li>
            ))}
        </ul>
    );
}
