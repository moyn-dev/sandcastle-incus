import { Link, usePage } from '@inertiajs/react';

import { unfinished } from '@/components/BoxJobState';
import BoxList from '@/components/BoxList';
import DeletedArchives from '@/components/DeletedArchives';
import usePollWhile from '@/hooks/usePollWhile';
import AppLayout from '@/layouts/AppLayout';
import type { ArchiveSummary } from '@/types/boxes';
import type { ListedBox } from '@/types/lists';
import type { SharedProps } from '@/types/shared';

type View = 'mine' | 'others' | 'deleted';

interface Props {
    view: View;
    boxes: ListedBox[];
    /** The Deleted view: the deleted Boxes whose archives the person may read. */
    archives: ArchiveSummary[];
    /** Set when Sandcastle did not answer, so the states are unknown. */
    sandcastle_error: string | null;
    github_error: string | null;
    /** Whether herdr links are on. */
    herdr: boolean;
}

const VIEWS: { view: View; label: string; empty: string }[] = [
    { view: 'mine', label: 'Mine', empty: 'You have no Box yet.' },
    { view: 'others', label: 'Others', empty: 'Nobody else has a Box in a repository you can read.' },
    { view: 'deleted', label: 'Deleted', empty: 'No deleted Boxes.' },
];

/** The Sandcastle Path of the tenant the listed Boxes live in: the first two labels of a Box's path. */
function tenantPath(boxes: ListedBox[]): string | null {
    const labels =
        boxes
            .find((box) => box.path)
            ?.path.split('/')
            .filter(Boolean) ?? [];
    return labels.length >= 2 ? `/${labels[0]}/${labels[1]}` : null;
}

export default function Index({ view, boxes, archives, sandcastle_error, github_error, herdr }: Props) {
    const current = VIEWS.find((entry) => entry.view === view) ?? VIEWS[0];
    const { running_jobs } = usePage<SharedProps>().props;
    usePollWhile(
        boxes.some((box) => unfinished(box.job)),
        ['boxes', 'archives', 'sandcastle_error', 'github_error', 'running_jobs', 'status'],
    );

    return (
        <AppLayout wide>
            <BoxList boxes={view === 'deleted' ? [] : boxes} from="/boxes" heading={<h1>Boxes</h1>}>
                {!!running_jobs && (
                    <p>
                        <Link href="/jobs">
                            {running_jobs} {running_jobs === 1 ? 'job' : 'jobs'} running
                        </Link>
                    </p>
                )}
                <nav aria-label="Views" className="mb-4 flex gap-4">
                    {VIEWS.map((entry) => (
                        <Link
                            key={entry.view}
                            href={entry.view === 'mine' ? '/boxes' : `/boxes?view=${entry.view}`}
                            aria-current={entry.view === view ? 'page' : undefined}
                            className={entry.view === view ? 'font-semibold text-fg no-underline' : undefined}
                        >
                            {entry.label}
                        </Link>
                    ))}
                </nav>
                {sandcastle_error && <p role="alert">{sandcastle_error}</p>}
                {github_error && <p role="alert">{github_error}</p>}
                {view === 'deleted' ? (
                    <DeletedArchives archives={archives} />
                ) : boxes.length === 0 ? (
                    <p className="text-muted">{current.empty}</p>
                ) : null}
            </BoxList>
            {herdr && view !== 'deleted' && (
                <p className="text-sm text-muted">
                    &ldquo;Add to herdr&rdquo; needs the <a href="/herdr-add">herdr-add</a> handler on your computer:
                    download it and run <code>bash herdr-add install</code> once. It reaches a Box with{' '}
                    <code>sc connect</code>, so <code>sc</code> on your computer must know the Boxes&rsquo; tenant. Run{' '}
                    <code>sc cd {tenantPath(boxes) ?? '<the tenant\u2019s path>'}</code> once.
                </p>
            )}
        </AppLayout>
    );
}
