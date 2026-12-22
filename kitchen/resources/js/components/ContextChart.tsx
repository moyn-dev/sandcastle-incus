import { type KeyboardEvent, type PointerEvent, useEffect, useRef, useState } from 'react';

import { compact, turnCost } from '@/components/statsFormat';
import type { SeriesPoint, Tone } from '@/types/insights';
import type { Moment } from '@/types/sessions';

/** A key moment above the plot. */
export interface Mark {
    moment: Moment;
    glyph: string;
    label: string;
    /** What every mark of this glyph means, for the key below the plot. */
    meaning: string;
    tone: Tone | null;
}

const LEFT = 44;
const RIGHT = 14;
const HEIGHT = 170;
const COST_HEIGHT = 60;
const MARK = 26;

const RING: Record<Tone, string> = { good: 'border-ok', warn: 'border-warn', bad: 'border-bad' };

/** The next of 1, 2, 2.5, 5 or 10 times a power of ten: a scale's top that halves well. */
function top(max: number): number {
    const power = 10 ** Math.floor(Math.log10(Math.max(1, max)));
    return ([1, 2, 2.5, 5, 10].find((step) => step * power >= max) ?? 10) * power;
}

/** Marks in rows, so that none covers another: each in the first row with room for it. */
function inRows<T extends { x: number }>(marks: T[]): (T & { row: number })[] {
    const ends: number[] = [];
    return [...marks]
        .sort((a, b) => a.x - b.x)
        .map((mark) => {
            const free = ends.findIndex((end) => end + MARK <= mark.x);
            const row = free === -1 ? ends.length : free;
            ends[row] = mark.x;
            return { ...mark, row };
        });
}

/** The context of each turn, and below it, on a scale of its own, what each turn cost. The marks are
 * buttons; the arrow keys go from turn to turn. */
export default function ContextChart({
    series,
    marks,
    onJump,
}: {
    series: SeriesPoint[];
    marks: Mark[];
    onJump: (moment: Moment) => void;
}) {
    const frame = useRef<HTMLDivElement>(null);
    const [width, setWidth] = useState(0);
    const [at, setAt] = useState<number | null>(null);
    useEffect(() => {
        const element = frame.current;
        if (!element) return;
        const observer = new ResizeObserver(([entry]) => {
            // A page that is not laid out has no width; the chart, and the focus in it, stay.
            setWidth((last) => entry.contentRect.width || last);
        });
        observer.observe(element);
        return () => observer.disconnect();
    }, []);

    const last = series.length - 1;
    const inner = Math.max(1, width - LEFT - RIGHT);
    const x = (n: number) => LEFT + (last === 0 ? inner / 2 : (inner * n) / last);
    const highest = top(Math.max(...series.map((point) => point.context_tokens)));
    const y = (tokens: number) => HEIGHT * (1 - tokens / highest);

    const costs = series.flatMap((point) => (point.cost_usd === null ? [] : [point.cost_usd]));
    const dearest = Math.max(...costs, 0);
    const barWidth = Math.max(1, Math.min(18, inner / series.length - 2));

    let turns = 0;
    const names = series.map((point) => {
        const from = turns + 1;
        turns += point.turns;
        return point.turns === 1 ? `Turn ${from}` : `Turns ${from} to ${turns}`;
    });
    const grouped = series.some((point) => point.turns > 1);

    const placed = inRows(
        marks.flatMap((mark) => {
            const moment = Date.parse(mark.moment.at);
            const after = series.findIndex((point) => point.at !== null && Date.parse(point.at) >= moment);
            return Number.isNaN(moment) ? [] : [{ ...mark, x: x(after === -1 ? last : after) }];
        }),
    );
    const rows = Math.max(0, ...placed.map((mark) => mark.row + 1));
    const meanings = new Map(marks.map((mark) => [mark.glyph, mark.meaning]));

    const said = (n: number) => {
        const point = series[n];
        const cost = point.cost_usd === null ? 'cost not available' : turnCost(point.cost_usd);
        return `${names[n]}: ${compact(point.context_tokens)} tokens, ${cost}`;
    };
    const point = (event: PointerEvent<HTMLDivElement>) => {
        const from = event.clientX - event.currentTarget.getBoundingClientRect().left - LEFT;
        setAt(Math.min(last, Math.max(0, Math.round((from / inner) * last))));
    };
    const step = (event: KeyboardEvent<HTMLDivElement>) => {
        const now = at ?? last;
        const next = { ArrowLeft: now - 1, ArrowRight: now + 1, Home: 0, End: last }[event.key];
        if (next !== undefined) {
            event.preventDefault();
            setAt(Math.min(last, Math.max(0, next)));
        }
    };

    return (
        <div ref={frame}>
            {width > 0 && (
                <>
                    <div className="relative" style={{ height: rows * MARK + 8 }}>
                        {placed.map((mark, n) => (
                            <span key={n}>
                                <span
                                    aria-hidden="true"
                                    className="absolute bottom-0 w-px bg-border"
                                    style={{ left: mark.x, top: mark.row * MARK + 22 }}
                                />
                                <button
                                    type="button"
                                    title={mark.label}
                                    aria-label={`${mark.label}. Show it in the transcript`}
                                    onClick={() => onJump(mark.moment)}
                                    className={`absolute size-6 rounded-full border-2 bg-card p-0 text-xs leading-none text-fg ${mark.tone ? RING[mark.tone] : 'border-muted'}`}
                                    style={{ left: mark.x - 12, top: mark.row * MARK }}
                                >
                                    {mark.glyph}
                                </button>
                            </span>
                        ))}
                    </div>
                    <div
                        role="slider"
                        tabIndex={0}
                        aria-label="Turn"
                        aria-valuemin={1}
                        aria-valuemax={series.length}
                        aria-valuenow={(at ?? last) + 1}
                        aria-valuetext={said(at ?? last)}
                        className="relative"
                        onPointerMove={point}
                        onPointerLeave={() => setAt(null)}
                        onFocus={() => setAt((now) => now ?? last)}
                        onBlur={() => setAt(null)}
                        onKeyDown={step}
                    >
                        <svg aria-hidden="true" width={width} height={HEIGHT + 10} className="block overflow-visible">
                            {[0, highest / 2, highest].map((tokens) => (
                                <g key={tokens}>
                                    <line
                                        x1={LEFT}
                                        x2={width - RIGHT}
                                        y1={y(tokens)}
                                        y2={y(tokens)}
                                        className="stroke-border"
                                    />
                                    <text x={0} y={y(tokens) + 4} className="fill-muted text-[11px]">
                                        {compact(tokens)}
                                    </text>
                                </g>
                            ))}
                            {last > 0 && (
                                <path
                                    d={series
                                        .map(
                                            (p, n) =>
                                                `${n ? 'L' : 'M'}${x(n).toFixed(1)} ${y(p.context_tokens).toFixed(1)}`,
                                        )
                                        .join('')}
                                    fill="none"
                                    strokeWidth={2}
                                    strokeLinejoin="round"
                                    className="stroke-part-1"
                                />
                            )}
                            {(at ?? (last === 0 ? 0 : null)) !== null && (
                                <circle
                                    cx={x(at ?? 0)}
                                    cy={y(series[at ?? 0].context_tokens)}
                                    r={5}
                                    strokeWidth={2}
                                    className="fill-part-1 stroke-card"
                                />
                            )}
                        </svg>
                        <p className="mt-3 mb-1 text-xs text-muted">
                            {costs.length === 0
                                ? 'Cost of each turn: not available, its model has no price here.'
                                : `Cost of ${grouped ? 'the turns at each point' : 'each turn'}, estimated from list prices. Highest: ${turnCost(dearest)}`}
                        </p>
                        {costs.length > 0 && (
                            <svg aria-hidden="true" width={width} height={COST_HEIGHT + 1} className="block">
                                <line
                                    x1={LEFT}
                                    x2={width - RIGHT}
                                    y1={COST_HEIGHT}
                                    y2={COST_HEIGHT}
                                    className="stroke-border"
                                />
                                {series.map((p, n) => {
                                    const height = dearest > 0 ? (COST_HEIGHT * (p.cost_usd ?? 0)) / dearest : 0;
                                    return (
                                        <rect
                                            key={n}
                                            x={x(n) - barWidth / 2}
                                            y={COST_HEIGHT - height}
                                            width={barWidth}
                                            height={height}
                                            rx={Math.min(2, barWidth / 2)}
                                            className={n === at ? 'fill-fg' : 'fill-part-1'}
                                        />
                                    );
                                })}
                            </svg>
                        )}
                        {at !== null && (
                            <>
                                <span
                                    aria-hidden="true"
                                    className="pointer-events-none absolute top-0 bottom-0 w-px bg-muted/60"
                                    style={{ left: x(at) }}
                                />
                                <span
                                    aria-hidden="true"
                                    className="pointer-events-none absolute top-1 z-10 rounded-md bg-fg px-2 py-1 text-xs whitespace-nowrap text-bg tabular-nums"
                                    style={x(at) < width / 2 ? { left: x(at) + 8 } : { right: width - x(at) + 8 }}
                                >
                                    {said(at)}
                                </span>
                            </>
                        )}
                    </div>
                    <p className="my-1 flex justify-between text-xs text-muted" style={{ paddingLeft: LEFT }}>
                        <span>turn 1</span>
                        {turns > 1 && <span>turn {turns}</span>}
                    </p>
                    {meanings.size > 0 && (
                        <ul className="m-0 flex list-none flex-wrap gap-x-4 gap-y-1 p-0 text-sm text-muted">
                            {[...meanings].map(([glyph, meaning]) => (
                                <li key={glyph}>
                                    <span aria-hidden="true" className="text-fg">
                                        {glyph}
                                    </span>{' '}
                                    {meaning}
                                </li>
                            ))}
                        </ul>
                    )}
                </>
            )}
        </div>
    );
}
