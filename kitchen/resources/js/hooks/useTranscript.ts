import { router } from '@inertiajs/react';
import { useState } from 'react';

import type { Moment, TranscriptEntry, TranscriptPart } from '@/types/sessions';

/** What to read next: from the end of one part to the start of a later one, or to the end. */
export interface Unread {
    from: number;
    until?: number;
}

/** A run of parts with nothing unread between them, and what is unread after it. */
export interface Run {
    entries: TranscriptEntry[];
    passedOver: number;
    after: Unread | null;
}

const ms = (entry: TranscriptEntry) => Date.parse(entry.at);

function times(part: TranscriptPart): number[] {
    return part.entries.map(ms).filter((at) => !Number.isNaN(at));
}

/** The unread stretch the moment lies in, or `null` when the parts read already hold it. */
function unreadAt(parts: TranscriptPart[], at: number): Unread | null {
    const next = parts.findIndex((part) => {
        const dated = times(part);
        return dated.length > 0 && Math.min(...dated) > at;
    });
    const before = next === -1 ? parts.at(-1) : parts[next - 1];
    if (before && Math.max(...times(before)) >= at) {
        return null;
    }
    const from = before?.to ?? 0;
    if (next === -1) {
        return before?.done ? null : { from };
    }
    return from < parts[next].from ? { from, until: parts[next].from } : null;
}

/** The entry nearest to the moment. Of several at one time, the kind that was meant. */
function nearest(parts: TranscriptPart[], { at, kind = 'tool' }: Moment): TranscriptEntry | undefined {
    const moment = Date.parse(at);
    const meant = (entry: TranscriptEntry) =>
        entry.kind === kind || (kind === 'tool' && entry.kind === 'result') ? 0 : 1;
    let best: { entry: TranscriptEntry; away: number } | undefined;
    for (const entry of parts.flatMap((part) => part.entries)) {
        const away = Math.abs(ms(entry) - moment);
        if (Number.isNaN(away) || ['title', 'cost', 'pull_request'].includes(entry.kind)) {
            continue;
        }
        if (!best || away < best.away || (away === best.away && meant(entry) < meant(best.entry))) {
            best = { entry, away };
        }
    }
    return best?.entry;
}

/** The parts read of a transcript, in order. They never overlap, so what is between two of them is
 * unread, and a moment is looked up in one such stretch on the server. */
export default function useTranscript(first: TranscriptPart) {
    const [parts, setParts] = useState<TranscriptPart[]>([first]);
    const [loading, setLoading] = useState(false);
    const [focus, setFocus] = useState<{ entry: TranscriptEntry | undefined; jump: number }>();

    const show = (among: TranscriptPart[], moment: Moment) =>
        setFocus((last) => ({ entry: nearest(among, moment), jump: (last?.jump ?? 0) + 1 }));

    const load = (unread: Unread, moment?: Moment) => {
        setLoading(true);
        router.reload({
            only: ['chunk'],
            data: { ...unread, at: moment?.at },
            preserveUrl: true,
            onSuccess: (page) => {
                const part = page.props.chunk as TranscriptPart;
                const now = [...parts.filter((other) => other.from !== part.from), part].sort(
                    (a, b) => a.from - b.from,
                );
                setParts(now);
                if (moment) {
                    show(now, moment);
                }
            },
            onFinish: () => setLoading(false),
        });
    };

    const jump = (moment: Moment) => {
        const unread = unreadAt(parts, Date.parse(moment.at));
        if (unread) {
            load(unread, moment);
        } else {
            show(parts, moment);
        }
    };

    const runs: Run[] = [];
    parts.forEach((part, n) => {
        const next = parts[n + 1];
        const after = next
            ? part.to < next.from
                ? { from: part.to, until: next.from }
                : null
            : part.done
              ? null
              : { from: part.to };
        const last = runs.at(-1);
        if (last && !last.after) {
            last.entries = last.entries.concat(part.entries);
            last.passedOver += part.passed_over;
            last.after = after;
        } else {
            runs.push({ entries: part.entries, passedOver: part.passed_over, after });
        }
    });

    return { runs, size: first.size, starts: parts[0].from, loading, load, jump, focus };
}
