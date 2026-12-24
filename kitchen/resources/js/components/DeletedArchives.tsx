import { Link } from '@inertiajs/react';

import type { ArchiveSummary } from '@/types/boxes';

function size(bytes: number): string {
    if (bytes < 1024 * 1024) {
        return `${Math.max(1, Math.round(bytes / 1024))} KB`;
    }
    return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

/** `expired`: the page is past its authorization deadline (#567), so the titles GitHub gave are left out until a frame. */
export default function DeletedArchives({
    archives,
    expired = false,
}: {
    archives: ArchiveSummary[];
    expired?: boolean;
}) {
    return (
        <section>
            <h2>Deleted Boxes</h2>
            {archives.length === 0 ? (
                <p className="text-muted">No deleted Box has an archive you can read.</p>
            ) : (
                <>
                    <table>
                        <thead>
                            <tr>
                                <th>Box</th>
                                <th>For</th>
                                <th>Launcher</th>
                                <th>Deleted</th>
                                <th>Archive</th>
                            </tr>
                        </thead>
                        <tbody>
                            {archives.map((archive) => (
                                <tr key={archive.id}>
                                    <td>
                                        {archive.box_id && (
                                            <span className="mr-2 font-mono text-accent" title="Box ID">
                                                {archive.box_id}
                                            </span>
                                        )}
                                        <code>{archive.machine}</code>
                                    </td>
                                    <td>
                                        <a href={archive.target.github_url}>{archive.target.label}</a>
                                        {archive.title && !expired && (
                                            <div className="text-sm text-muted">{archive.title}</div>
                                        )}
                                    </td>
                                    <td>{archive.login}</td>
                                    <td>{archive.deleted_at}</td>
                                    <td>
                                        <Link href={`/archives/${archive.id}`}>Sessions</Link>{' '}
                                        {archive.download && (
                                            <>
                                                &middot;{' '}
                                                <a href={`/archives/${archive.id}/download`} download>
                                                    Download
                                                </a>{' '}
                                            </>
                                        )}
                                        <span className="text-sm text-muted">{size(archive.bytes)}</span>
                                    </td>
                                </tr>
                            ))}
                        </tbody>
                    </table>
                    <p className="text-sm text-muted">
                        The agent sessions of a Box, archived when it was deleted: Claude Code&rsquo;s{' '}
                        <code>~/.claude/projects</code>, Codex&rsquo;s <code>~/.codex/sessions</code>, agy&rsquo;s{' '}
                        <code>~/.gemini/antigravity-cli/conversations</code> and T3&rsquo;s database, as a{' '}
                        <code>.tar.zst</code>.{' '}
                        {archives[0].keep_days ? `Kept for ${archives[0].keep_days} days.` : 'Kept for good.'}
                    </p>
                </>
            )}
        </section>
    );
}
