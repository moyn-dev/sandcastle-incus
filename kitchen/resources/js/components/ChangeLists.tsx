import { Link } from '@inertiajs/react';
import type { ReactNode } from 'react';

import type {
    Change,
    ChangeEntry,
    ChangeGroup,
    ChangeHistory,
    ChangePreview,
    Changelog,
    FileChange,
    Knowledge,
    LaunchedChanges,
    PartChange,
} from '@/types/changes';
import When from './When';

/** The groups in the order they are shown. */
const groups: Record<ChangeGroup, string> = {
    tools: 'Tools',
    skill_packs: 'Skill packs',
    kitchen_skills: 'Kitchen skills',
    instructions: 'Instructions and Box files',
    setup: 'Repository setup',
};

const changes: Record<Change, { word: string; tone: string }> = {
    added: { word: 'added', tone: 'bg-ok/10 text-ok' },
    updated: { word: 'updated', tone: 'bg-accent/10 text-accent' },
    removed: { word: 'removed', tone: 'bg-bad/10 text-bad' },
    kept: { word: 'left alone', tone: 'bg-code text-muted' },
    off: { word: 'off', tone: 'bg-code text-muted' },
    unknown: { word: 'unknown', tone: 'bg-warn/10 text-warn' },
    runs: { word: 'runs again', tone: 'bg-accent/10 text-accent' },
};

const text = 'max-h-80 overflow-auto rounded-lg bg-code p-3 font-mono text-xs whitespace-pre-wrap wrap-anywhere';

/** Only web links: an answer's `url` and `link` come from GitHub's data, never from markup. */
function web(href: string | null): string | null {
    return href && /^https?:\/\//i.test(href) ? href : null;
}

function Out({ href, children }: { href: string | null; children: ReactNode }) {
    const safe = web(href);
    if (!safe) return <>{children}</>;
    return (
        <a href={safe} target="_blank" rel="noopener noreferrer">
            {children}
        </a>
    );
}

function Chip({ change }: { change: Change }) {
    const { word, tone } = changes[change];
    return <span className={`shrink-0 rounded-full px-2 py-0.5 text-xs font-semibold ${tone}`}>{word}</span>;
}

function FromTo({ from, to }: { from: string | null; to: string | null }) {
    if (!from && !to) return null;
    return (
        <span className="font-mono text-xs wrap-anywhere">
            {from && <span className={to ? 'text-muted' : 'text-muted line-through'}>{from}</span>}
            {from && to && ' → '}
            {to}
        </span>
    );
}

/** A unified diff as text, each line coloured by its first character. */
function Diff({ diff }: { diff: string }) {
    return (
        <pre className={text}>
            {diff.split('\n').map((line, i) => {
                const tone =
                    line.startsWith('+++') || line.startsWith('---')
                        ? 'text-muted'
                        : line.startsWith('+')
                          ? 'bg-ok/10 text-ok'
                          : line.startsWith('-')
                            ? 'bg-bad/10 text-bad'
                            : line.startsWith('@@')
                              ? 'text-accent'
                              : '';
                return (
                    <span key={i} className={`block ${tone}`}>
                        {line || ' '}
                    </span>
                );
            })}
        </pre>
    );
}

function File({ file }: { file: FileChange }) {
    return (
        <li className="space-y-1">
            <div className="flex flex-wrap items-center gap-2">
                <span className="font-mono text-xs wrap-anywhere">{file.path}</span>
                <Chip change={file.change} />
                {file.lines !== null && (
                    <span className="text-xs text-muted">
                        {file.lines} line{file.lines === 1 ? '' : 's'}
                    </span>
                )}
            </div>
            {file.diff ? <Diff diff={file.diff} /> : <p className="text-xs text-muted">No diff to show.</p>}
        </li>
    );
}

function ChangelogBody({ changelog }: { changelog: Exclude<Changelog, { kind: 'unavailable' }> }) {
    switch (changelog.kind) {
        case 'releases':
            return (
                <ul className="space-y-3">
                    {changelog.releases.map((release) => (
                        <li key={release.tag} className="space-y-1">
                            <div className="flex flex-wrap items-baseline gap-x-2 text-xs">
                                <Out href={release.url}>
                                    <strong>{release.name || release.tag}</strong>
                                </Out>
                                {release.published_at && (
                                    <span className="text-muted">
                                        <When at={release.published_at} />
                                    </span>
                                )}
                            </div>
                            {release.notes.trim() ? (
                                <pre className={text}>{release.notes}</pre>
                            ) : (
                                <p className="text-xs text-muted">No release notes.</p>
                            )}
                        </li>
                    ))}
                    {!changelog.complete && <li className="text-xs text-muted">Older releases are not listed.</li>}
                </ul>
            );
        case 'commits':
            return (
                <ul className="space-y-1.5 text-xs">
                    {changelog.commits.map((commit) => (
                        <li key={commit.sha} className="wrap-anywhere">
                            <Out href={commit.url}>
                                <span className="font-mono">{commit.sha.slice(0, 7)}</span>
                            </Out>{' '}
                            {commit.title}
                            {(commit.author || commit.date) && (
                                <span className="text-muted">
                                    {' '}
                                    · {commit.author}
                                    {commit.author && commit.date && ', '}
                                    {commit.date && <When at={commit.date} />}
                                </span>
                            )}
                        </li>
                    ))}
                    {changelog.total > changelog.commits.length && (
                        <li className="text-muted">
                            {changelog.total - changelog.commits.length} more ·{' '}
                            <Out href={changelog.url}>all {changelog.total} on GitHub</Out>
                        </li>
                    )}
                </ul>
            );
        case 'files':
            return (
                <ul className="space-y-3">
                    {changelog.files.map((file) => (
                        <File key={file.path} file={file} />
                    ))}
                </ul>
            );
    }
}

function changelogLabel(changelog: Exclude<Changelog, { kind: 'unavailable' }>): string {
    switch (changelog.kind) {
        case 'releases':
            return `Release notes (${changelog.releases.length})`;
        case 'commits':
            return `Commits (${changelog.total})`;
        case 'files':
            return `Files (${changelog.files.length})`;
    }
}

function Entry({ entry }: { entry: ChangeEntry }) {
    const { changelog } = entry;
    return (
        <li className="space-y-1 border-b border-border py-2.5 last:border-b-0">
            <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                <strong className="wrap-anywhere">
                    <Out href={entry.link}>{entry.name}</Out>
                </strong>
                <Chip change={entry.change} />
                <FromTo from={entry.from} to={entry.to} />
            </div>
            {entry.note && <p className="m-0 text-xs text-muted">{entry.note}</p>}
            {changelog &&
                (changelog.kind === 'unavailable' ? (
                    <p className="m-0 text-xs text-muted italic">No changelog: {changelog.why}</p>
                ) : (
                    <details className="text-xs">
                        <summary className="cursor-pointer font-medium text-accent">
                            {changelogLabel(changelog)}
                        </summary>
                        <div className="mt-2">
                            <ChangelogBody changelog={changelog} />
                        </div>
                    </details>
                ))}
        </li>
    );
}

function KnownLine({ known }: { known: Knowledge }) {
    switch (known.state) {
        case 'current':
            return (
                <p className="m-0 text-xs text-muted">
                    The Box said what it has <When at={known.observed_at} />.
                </p>
            );
        case 'last_known':
            return (
                <p className="m-0 text-xs text-warn">
                    Last known, as of <When at={known.observed_at} />: {known.why}
                </p>
            );
        case 'unknown':
            return <p className="m-0 text-xs text-warn">Not known yet: {known.why}</p>;
    }
}

function Upstream({ upstream }: { upstream: ChangePreview['upstream'] }) {
    if (upstream.error)
        return (
            <p className="m-0 text-xs text-bad">
                {upstream.error}
                {upstream.checked_at && (
                    <>
                        {' '}
                        (asked <When at={upstream.checked_at} />)
                    </>
                )}
                . Newer releases may be missing.
            </p>
        );
    if (upstream.never_asked || !upstream.checked_at)
        return <p className="m-0 text-xs text-muted">GitHub not checked yet, so newer versions may be missing.</p>;
    return (
        <p className="m-0 text-xs text-muted">
            GitHub checked <When at={upstream.checked_at} />.
        </p>
    );
}

/** The threads an Update T3 restart would end, and what it keeps. */
export function EndingThreads({ preview, reading }: { preview: ChangePreview | null; reading: boolean }) {
    return (
        <div className="space-y-2 rounded-lg border border-warn/40 bg-warn/5 p-3 text-xs">
            <p className="m-0">
                This launches the Box again, which also updates its other tools, and restarts T3.{' '}
                <strong>The restart ends every agent session that runs on the Box. Threads and files stay.</strong>
            </p>
            {preview && (preview.t3.running || preview.t3.pinned) && preview.t3.running !== preview.t3.pinned && (
                <p className="m-0">
                    T3 <FromTo from={preview.t3.running} to={preview.t3.pinned} />
                    {preview.t3.installed &&
                        preview.t3.installed !== preview.t3.running &&
                        ` (${preview.t3.installed} installed)`}
                </p>
            )}
            {!preview ? (
                <p className="m-0 text-muted">
                    {reading ? 'Reading which threads work now…' : 'Which threads work now is not known.'}
                </p>
            ) : preview.working_observed_at === null ? (
                <p className="m-0 text-warn">T3 was not read, so the threads that work now are not known.</p>
            ) : preview.working.length === 0 ? (
                <p className="m-0 text-muted">
                    No thread works or waits now (read <When at={preview.working_observed_at} />
                    ).
                </p>
            ) : (
                <>
                    <p className="m-0">
                        These threads work or wait now (read <When at={preview.working_observed_at} />
                        ), and their agent sessions end:
                    </p>
                    <ul className="m-0 list-none space-y-1 p-0">
                        {preview.working.map((thread, i) => (
                            <li key={i} className="flex items-center gap-2">
                                <span
                                    className={`rounded-full px-2 py-0.5 font-semibold ${thread.state === 'waiting' ? 'bg-orange-500/15 text-orange-800 dark:text-orange-300' : 'bg-ok/10 text-ok'}`}
                                >
                                    {thread.state}
                                </span>
                                <span className="min-w-0 wrap-anywhere">{thread.title}</span>
                            </li>
                        ))}
                    </ul>
                </>
            )}
        </div>
    );
}

/** What a relaunch would change, grouped; unchanged parts are not listed. */
export function PreviewList({ preview }: { preview: ChangePreview }) {
    const shown = (Object.keys(groups) as ChangeGroup[])
        .map((group) => ({ group, entries: preview.entries.filter((entry) => entry.group === group) }))
        .filter(({ entries }) => entries.length > 0);
    const logs = preview.entries.some((entry) => entry.changelog && entry.changelog.kind !== 'unavailable');
    return (
        <div className="space-y-4">
            <div className="space-y-1">
                <p
                    className={`m-0 font-semibold ${preview.up_to_date ? 'text-ok' : preview.count ? 'text-accent' : ''}`}
                >
                    {preview.summary}
                </p>
                <KnownLine known={preview.known} />
                <Upstream upstream={preview.upstream} />
            </div>
            {preview.up_to_date && !shown.length && (
                <p className="text-muted">A relaunch keeps everything as it is now.</p>
            )}
            {logs && <p className="m-0 rounded-lg bg-code p-2.5 text-xs text-muted">{preview.untrusted}</p>}
            {shown.map(({ group, entries }) => (
                <section key={group} aria-label={groups[group]}>
                    <h3 className="m-0 border-b border-border pb-1 text-sm font-semibold">{groups[group]}</h3>
                    <ul className="m-0 list-none p-0">
                        {entries.map((entry, i) => (
                            <Entry key={`${entry.name}-${i}`} entry={entry} />
                        ))}
                    </ul>
                </section>
            ))}
        </div>
    );
}

const turnedWords: Record<NonNullable<PartChange['turned']>, string> = {
    on: 'turned on on this Box',
    off: 'turned off on this Box',
    default: 'back to the default on this Box',
};

function Launch({ launch }: { launch: LaunchedChanges }) {
    return (
        <li className="space-y-1.5 border-b border-border py-3 last:border-b-0">
            <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                <Link href={`/jobs/${launch.job}`} className="font-semibold">
                    Launch #{launch.job}
                </Link>
                <span
                    className={`rounded-full px-2 py-0.5 text-xs font-semibold ${launch.outcome === 'done' ? 'bg-ok/10 text-ok' : 'bg-bad/10 text-bad'}`}
                >
                    {launch.outcome}
                </span>
                {launch.update_t3 && (
                    <span className="rounded-full bg-accent/10 px-2 py-0.5 text-xs font-semibold text-accent">
                        Update T3
                    </span>
                )}
                <span className="text-xs text-muted">
                    <When at={launch.started_at} />
                </span>
            </div>
            {launch.changes.length === 0 ? (
                launch.read_after && <p className="m-0 text-xs text-muted">Nothing changed.</p>
            ) : (
                <>
                    {launch.before_at === null && (
                        <p className="m-0 text-xs text-muted">
                            The Box had not said what it had before, so every part counts as new.
                        </p>
                    )}
                    <ul className="m-0 list-none space-y-0.5 p-0 text-xs">
                        {launch.changes.map((change, i) => (
                            <li key={i} className="flex flex-wrap items-center gap-x-2">
                                <span className="text-muted">{groups[change.group]}</span>
                                <strong className="wrap-anywhere">{change.name}</strong>
                                <FromTo from={change.from} to={change.to} />
                                {change.turned && <span className="text-muted">{turnedWords[change.turned]}</span>}
                            </li>
                        ))}
                    </ul>
                </>
            )}
            {!launch.read_after && <p className="m-0 text-xs text-warn">The Box was not read after the launch.</p>}
            {launch.differences.length > 0 && (
                <div className="space-y-0.5 text-xs">
                    <p className="m-0 font-semibold text-warn">Not as the preview said:</p>
                    <ul className="m-0 list-none space-y-0.5 p-0">
                        {launch.differences.map((difference, i) => (
                            <li key={i} className="wrap-anywhere">
                                <strong>{difference.name}</strong>: expected{' '}
                                <span className="font-mono">{difference.expected ?? 'none'}</span>, got{' '}
                                <span className="font-mono">{difference.got ?? 'none'}</span>
                            </li>
                        ))}
                    </ul>
                </div>
            )}
        </li>
    );
}

/** The Box's launches since the Kitchen keeps what they changed, newest first. */
export function HistoryList({ history }: { history: ChangeHistory }) {
    if (!history.launches.length) return <p className="text-muted">No launch of this Box is recorded yet.</p>;
    return (
        <ul className="m-0 list-none p-0">
            {history.launches.map((launch) => (
                <Launch key={launch.job} launch={launch} />
            ))}
        </ul>
    );
}
