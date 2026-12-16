const WIDTH = 64;
const HEIGHT = 18;
const PAD = 2;

/**
 * A small line of recent values on a fixed scale from 0 to `max`, so an idle Box draws a flat line low down rather
 * than noise stretched to the full height. A `null` value leaves a gap. The newest value is marked with a dot, and
 * hovering a point names it.
 */
export default function Sparkline({
    values,
    max,
    labels,
    label,
}: {
    values: (number | null)[];
    max: number;
    /** One per value, shown on hover. */
    labels: string[];
    /** What the whole line shows, for a screen reader. */
    label: string;
}) {
    const step = values.length > 1 ? (WIDTH - 2 * PAD) / (values.length - 1) : 0;
    const x = (i: number) => PAD + i * step;
    const y = (v: number) => HEIGHT - PAD - (Math.min(Math.max(v, 0), max) / (max || 1)) * (HEIGHT - 2 * PAD);

    let path = '';
    let drawing = false;
    values.forEach((v, i) => {
        if (v === null) {
            drawing = false;
            return;
        }
        path += `${drawing ? 'L' : 'M'}${x(i).toFixed(1)},${y(v).toFixed(1)}`;
        drawing = true;
    });
    const last = values.findLastIndex((v) => v !== null);

    return (
        <svg
            width={WIDTH}
            height={HEIGHT}
            viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
            role="img"
            aria-label={label}
            className="shrink-0 overflow-visible text-accent"
        >
            <line
                x1={PAD}
                x2={WIDTH - PAD}
                y1={HEIGHT - PAD}
                y2={HEIGHT - PAD}
                className="stroke-border"
                strokeWidth={1}
            />
            <path
                d={path}
                fill="none"
                stroke="currentColor"
                strokeWidth={1.5}
                strokeLinejoin="round"
                strokeLinecap="round"
            />
            {last >= 0 && <circle cx={x(last)} cy={y(values[last] as number)} r={2} fill="currentColor" />}
            {values.map((_, i) => (
                <rect
                    key={i}
                    x={x(i) - Math.max(step, 4) / 2}
                    y={0}
                    width={Math.max(step, 4)}
                    height={HEIGHT}
                    fill="transparent"
                >
                    <title>{labels[i]}</title>
                </rect>
            ))}
        </svg>
    );
}
