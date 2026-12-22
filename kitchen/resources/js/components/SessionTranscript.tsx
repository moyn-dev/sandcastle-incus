import Transcript from '@/components/Transcript';
import type useTranscript from '@/hooks/useTranscript';
import type { Unread } from '@/hooks/useTranscript';

/** An archived session's transcript, a part at a time: each stretch not read yet has a button that
 * reads on from where it starts. */
export default function SessionTranscript({ transcript }: { transcript: ReturnType<typeof useTranscript> }) {
    const { runs, size, starts, loading, load, focus } = transcript;
    const share = (offset: number) => `${Math.round((100 * offset) / Math.max(1, size))}%`;
    const more = (unread: Unread) => (
        <p className="flex flex-wrap items-center gap-3">
            <button type="button" onClick={() => load(unread)} disabled={loading}>
                {loading ? 'Loading' : 'Show more'}
            </button>
            <span className="text-sm text-muted">
                {unread.until === undefined
                    ? `${share(unread.from)} shown`
                    : `Not shown: ${share(unread.from)} to ${share(unread.until)} of the transcript`}
            </span>
        </p>
    );

    return (
        <section aria-busy={loading}>
            {starts > 0 && more({ from: 0, until: starts })}
            {runs.map((run, n) => (
                <div key={n}>
                    <Transcript entries={run.entries} focus={focus?.entry} jump={focus?.jump} />
                    {run.passedOver > 0 && (
                        <p className="text-muted">
                            {run.passedOver} {run.passedOver === 1 ? 'record was' : 'records were'} too long to show.
                        </p>
                    )}
                    {run.after && more(run.after)}
                </div>
            ))}
            {!runs.at(-1)?.after && <p className="text-muted">The end of the session.</p>}
        </section>
    );
}
