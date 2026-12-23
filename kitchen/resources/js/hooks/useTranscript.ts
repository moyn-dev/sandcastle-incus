import { router } from '@inertiajs/react';
import { useState } from 'react';

import type { Moment, TranscriptEntry, TranscriptPart } from '@/types/sessions';

import { nearest, unreadAt, type Found, type Unread } from './moments';

/** A run of parts with nothing unread between them, and what is unread after it. */
export interface Run {
    entries: TranscriptEntry[];
    passedOver: number;
    after: Unread | null;
}

/** The parts read of a transcript, in order. They never overlap, so what is between two of them is
 * unread, and a moment is looked up in one such stretch on the server. */
export default function useTranscript(first: TranscriptPart) {
    const [parts, setParts] = useState<TranscriptPart[]>([first]);
    const [loading, setLoading] = useState(false);
    const [focus, setFocus] = useState<{ found: Found | undefined; jump: number }>();

    const show = (among: TranscriptPart[], moment: Moment) =>
        setFocus((last) => ({ found: nearest(among, moment), jump: (last?.jump ?? 0) + 1 }));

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
