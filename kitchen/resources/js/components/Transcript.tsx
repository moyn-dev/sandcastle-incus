import { useEffect, useRef } from 'react';

import type { Found } from '@/hooks/moments';
import type { TranscriptEntry } from '@/types/sessions';

function time(at: string): string {
    return at.slice(11, 19);
}

function Block({
    entry,
    result,
    open,
}: {
    entry: TranscriptEntry;
    result: TranscriptEntry | undefined;
    open?: boolean;
}) {
    switch (entry.kind) {
        case 'tool':
            return (
                <details open={open} className={result?.error ? 'text-bad' : undefined}>
                    <summary className="cursor-pointer">
                        <small className="text-muted">{time(entry.at)}</small> <b>{entry.name}</b>{' '}
                        <code>{entry.text}</code>
                        {!result && <small className="text-muted"> running</small>}
                    </summary>
                    {result?.text && <pre className="log">{result.text}</pre>}
                </details>
            );
        case 'result':
            return (
                <details open={open} className={entry.error ? 'text-bad' : undefined}>
                    <summary className="cursor-pointer">
                        <small className="text-muted">{time(entry.at)}</small> <b>result</b>
                    </summary>
                    <pre className="log">{entry.text}</pre>
                </details>
            );
        case 'thinking':
            return (
                <details open>
                    <summary className="cursor-pointer">
                        <small className="text-muted">{time(entry.at)}</small> thinking
                    </summary>
                    <pre className="log text-muted">{entry.text}</pre>
                </details>
            );
        case 'pull_request':
            return (
                <p>
                    <small className="text-muted">{time(entry.at)}</small> pull request{' '}
                    <a href={entry.text} rel="noreferrer">
                        {entry.text}
                    </a>
                </p>
            );
        case 'title':
        case 'cost':
            return (
                <p className="text-muted">
                    <small>{time(entry.at)}</small> {entry.kind}: {entry.text}
                </p>
            );
        default:
            return (
                <div className={entry.kind === 'prompt' ? 'border-l-4 border-accent pl-3' : undefined}>
                    <small className="text-muted">
                        {time(entry.at)} {entry.kind}
                    </small>
                    <pre className="whitespace-pre-wrap">{entry.text}</pre>
                </div>
            );
    }
}

/** The entry a person jumped to: marked, scrolled to and focused, with its details open. */
function Focused({
    entry,
    result,
    elsewhere,
}: {
    entry: TranscriptEntry;
    result: TranscriptEntry | undefined;
    elsewhere: boolean;
}) {
    const ref = useRef<HTMLDivElement>(null);
    useEffect(() => {
        const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
        ref.current?.scrollIntoView({ block: 'center', behavior: calm ? 'auto' : 'smooth' });
        ref.current?.focus({ preventScroll: true });
    }, []);

    return (
        <div
            ref={ref}
            tabIndex={-1}
            className="rounded-md border-l-4 border-accent bg-accent/10 px-3 py-2 outline-none"
        >
            {elsewhere && (
                <p className="m-0 text-sm text-muted">
                    Nothing to show at that moment. This is the entry nearest to it.
                </p>
            )}
            <Block entry={entry} result={result} open />
        </div>
    );
}

/** A transcript's entries as blocks. A tool call shows its result once it has come, also when
 * the result came in a later read; a title or pull request link is shown once. `focus` holds one of
 * the entries, and `jump` changes with each jump, also with one to the same entry. */
export default function Transcript({
    entries,
    focus,
    jump,
}: {
    entries: TranscriptEntry[];
    focus?: Found;
    jump?: number;
}) {
    const results = new Map(entries.filter((e) => e.kind === 'result' && e.ref).map((e) => [e.ref, e]));
    const calls = new Set(entries.filter((e) => e.kind === 'tool' && e.ref).map((e) => e.ref));
    const seen = new Set<string>();
    const shown = entries.filter((entry) => {
        if (entry.kind === 'result' && calls.has(entry.ref)) {
            return false;
        }
        if (entry.kind === 'title' || entry.kind === 'pull_request') {
            // Claude Code writes the title again with each turn, and a pull request's link more than once.
            const key = `${entry.kind}:${entry.text}`;
            if (seen.has(key)) {
                return false;
            }
            seen.add(key);
        }
        return true;
    });

    if (shown.length === 0) {
        return <p className="text-muted">Nothing in this session reads as a transcript yet.</p>;
    }

    return (
        <div className="flex flex-col gap-2">
            {shown.map((entry, index) => {
                const result = entry.kind === 'tool' ? results.get(entry.ref) : undefined;
                return focus && (entry === focus.entry || result === focus.entry) ? (
                    <Focused key={`focus-${jump}`} entry={entry} result={result} elsewhere={focus.elsewhere} />
                ) : (
                    <Block key={index} entry={entry} result={result} />
                );
            })}
        </div>
    );
}
