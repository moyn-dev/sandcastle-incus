import type { Moment, TranscriptEntry, TranscriptPart } from '@/types/sessions';

/** What to read next: from the end of one part to the start of a later one, or to the end. */
export interface Unread {
    from: number;
    until?: number;
}

const ms = (entry: TranscriptEntry) => Date.parse(entry.at);

function times(part: TranscriptPart, counts: (entry: TranscriptEntry) => boolean = () => true): number[] {
    return part.entries
        .filter(counts)
        .map(ms)
        .filter((at) => !Number.isNaN(at));
}

/** The unread stretch the moment lies in, or `null` when the parts read already hold it. A result
 * says nothing of how far a part goes: T3 puts it right after its call, with the time it ended. */
export function unreadAt(parts: TranscriptPart[], at: number): Unread | null {
    if (parts.some((part) => times(part).includes(at))) {
        return null;
    }
    const next = parts.findIndex((part) => {
        const dated = times(part);
        return dated.length > 0 && Math.min(...dated) > at;
    });
    const before = next === -1 ? parts.at(-1) : parts[next - 1];
    if (before && Math.max(...times(before, (entry) => entry.kind !== 'result')) >= at) {
        return null;
    }
    const from = before?.to ?? 0;
    if (next === -1) {
        return before?.done ? null : { from };
    }
    return from < parts[next].from ? { from, until: parts[next].from } : null;
}

/** An entry a jump found, and whether it is of another moment than the one asked for. */
export interface Found {
    entry: TranscriptEntry;
    elsewhere: boolean;
}

/** The entry nearest to the moment. Of several at one time, the kind that was meant. */
export function nearest(parts: TranscriptPart[], { at, kind = 'tool' }: Moment): Found | undefined {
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
    // The time of some marks has no fraction of its second.
    return best && { entry: best.entry, elsewhere: best.away >= 1000 };
}
