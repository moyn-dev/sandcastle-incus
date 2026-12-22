import { Link } from '@inertiajs/react';

import { duration } from '@/components/SessionExplorer';
import { compact } from '@/components/statsFormat';
import When from '@/components/When';
import type { RebuildListing } from '@/types/stats';

/**
 * The cache rebuilds of the sessions the explorer's filters match (#524), newest first: turns that wrote more than
 * half of a context that did not shrink to the cache again, as after a pause longer than the cache keeps.
 */
export default function RebuildList({ listing }: { listing: RebuildListing }) {
    return (
        <section aria-labelledby="rebuilds-heading" className="mt-6">
            <h2 id="rebuilds-heading">Cache rebuilds</h2>
            <p className="text-muted">
                Turns of the sessions above that wrote most of their context to the cache again, often after a pause
                longer than the cache keeps it. {listing.total} {listing.total === 1 ? 'rebuild' : 'rebuilds'}
                {listing.total > listing.rebuilds.length && `, the newest ${listing.rebuilds.length} shown`}.
            </p>
            {listing.rebuilds.length === 0 ? (
                <p className="text-muted">No rebuild matches.</p>
            ) : (
                <div className="overflow-x-auto">
                    <table>
                        <thead>
                            <tr>
                                <th>Time</th>
                                <th>Session</th>
                                <th>Box</th>
                                <th>Context</th>
                                <th>Cache write</th>
                                <th>After</th>
                            </tr>
                        </thead>
                        <tbody className="tabular-nums">
                            {listing.rebuilds.map((rebuild, n) => (
                                <tr key={`${rebuild.session_id}-${rebuild.at ?? n}`}>
                                    <td>{rebuild.at ? <When at={rebuild.at} /> : '–'}</td>
                                    <td className="max-w-sm">
                                        <Link href={rebuild.href}>{rebuild.title ?? '(no title)'}</Link>
                                        <div className="text-xs text-muted">{rebuild.agent}</div>
                                    </td>
                                    <td className="whitespace-nowrap font-mono">
                                        {rebuild.box_id && <span className="mr-1 text-accent">{rebuild.box_id}</span>}
                                        {rebuild.machine}
                                    </td>
                                    <td>{compact(rebuild.context_tokens)}</td>
                                    <td>{compact(rebuild.cache_write_tokens)}</td>
                                    <td>
                                        {rebuild.seconds_since_previous === null
                                            ? '–'
                                            : duration(rebuild.seconds_since_previous)}
                                    </td>
                                </tr>
                            ))}
                        </tbody>
                    </table>
                </div>
            )}
        </section>
    );
}
