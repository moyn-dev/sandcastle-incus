import { Link, router, usePage } from '@inertiajs/react';
import { type ReactNode, useEffect, useRef, useState } from 'react';

import JobToast from '@/components/JobToast';
import LaunchField from '@/components/LaunchField';
import type { SharedProps } from '@/types/shared';

const PAGES = [
    { href: '/', label: 'Dashboard' },
    { href: '/warnings', label: 'Warnings' },
    { href: '/tools', label: 'Tools' },
    { href: '/stats', label: 'Statistics' },
    { href: '/t3-hub', label: 'T3 hub' },
    { href: '/jobs', label: 'Jobs' },
    { href: '/settings', label: 'Settings' },
] as const;

const WARNINGS_POLL_MS = 15_000;

/** The page the URL is on, for the navigation: `/jobs/12` is under Jobs, `/stats/sessions/3` under Statistics, a Box's pages under the Dashboard. */
function section(url: string): string {
    const path = url.split('?')[0];
    if (path === '/warnings') return '/warnings';
    if (path.startsWith('/tools')) return '/tools';
    if (path.startsWith('/stats')) return '/stats';
    if (path.startsWith('/t3-hub')) return '/t3-hub';
    if (path.startsWith('/jobs')) return '/jobs';
    if (path.startsWith('/settings')) return '/settings';
    return '/';
}

/**
 * The number of warnings not dismissed (#551): the page's own prop, then `/warnings/count` every 15 seconds while the tab
 * is visible. A fetch, never a partial reload: on some pages that would run the page's handler, which reaches a Box.
 * Each page response that carries the prop applies it, also when its value is the one before (a poll may have moved the
 * badge since), and a partial reload that leaves it out keeps the old value in the page, so it applies nothing. Each
 * applied prop and each fetch takes the next number of `latest`, and only the answer to the latest fetch is shown: an
 * older answer that arrives after a dismissal's new prop would put the old count back.
 */
function useWarningsCount(initial: number | null | undefined, signedIn: boolean): number | null {
    const [count, setCount] = useState(initial ?? null);
    const latest = useRef(0);

    useEffect(() => {
        const carrying = new Set<string>();
        const offStart = router.on('start', ({ detail: { visit } }) => {
            const asked = visit.only.length === 0 || visit.only.includes('warnings_count');
            if (asked && !visit.except.includes('warnings_count')) carrying.add(visit.id);
        });
        const apply = (page: { props: object } | undefined, visitId: string | undefined) => {
            if (!page || !('warnings_count' in page.props) || visitId === undefined || !carrying.has(visitId)) return;
            const carried = (page.props as Partial<SharedProps>).warnings_count;
            latest.current += 1;
            setCount(typeof carried === 'number' ? carried : null);
        };
        // A form that fails validation answers with a page too, and the count in it is as new.
        const offSuccess = router.on('success', ({ detail: { page, visitId } }) => apply(page, visitId));
        const offError = router.on('error', ({ detail: { page, visitId } }) => apply(page, visitId));
        const offFinish = router.on('finish', ({ detail: { visit } }) => {
            carrying.delete(visit.id);
        });
        return () => {
            offStart();
            offSuccess();
            offError();
            offFinish();
        };
    }, []);

    useEffect(() => {
        if (!signedIn) return;
        const ask = () => {
            if (document.visibilityState !== 'visible') return;
            const asked = ++latest.current;
            void fetch('/warnings/count', { headers: { Accept: 'application/json' }, credentials: 'same-origin' })
                .then((response) => (response.ok ? (response.json() as Promise<{ count: number }>) : null))
                .then((answer) => {
                    if (answer && asked === latest.current) setCount(answer.count);
                })
                .catch(() => undefined);
        };
        const timer = window.setInterval(ask, WARNINGS_POLL_MS);
        document.addEventListener('visibilitychange', ask);
        return () => {
            window.clearInterval(timer);
            document.removeEventListener('visibilitychange', ask);
        };
    }, [signedIn]);

    return count;
}

function Badge({ n, label, tone }: { n: number; label: string; tone: string }) {
    return (
        <span className={`ml-1.5 rounded-full px-1.5 text-xs font-bold ${tone}`} title={label}>
            <span aria-hidden="true">{n}</span>
            <span className="sr-only">, {label}</span>
        </span>
    );
}

export default function AppLayout({
    children,
    wide = false,
    warnings: pushed,
    running,
}: {
    children: ReactNode;
    wide?: boolean;
    /** The count a page keeps current itself, as the Dashboard's stream does (#567): the layout then asks for none. */
    warnings?: number | null;
    /** The running jobs a page keeps current itself, as the Dashboard's stream does, instead of the page's prop. */
    running?: number | null;
}) {
    const { status, user, job_toast, running_jobs: shared, warnings_count } = usePage<SharedProps>().props;
    const running_jobs = running === undefined ? shared : running;
    const { url } = usePage();
    const current = section(url);
    const counted = useWarningsCount(warnings_count, !!user && pushed === undefined);
    const warnings = pushed === undefined ? counted : pushed;

    return (
        <>
            <header className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b border-border bg-card px-5 py-2.5">
                <Link href="/" className="text-lg font-extrabold text-fg no-underline">
                    Kitchen
                </Link>
                {user ? (
                    <>
                        <nav aria-label="Pages" className="flex flex-wrap items-center gap-1">
                            {PAGES.map((page) => (
                                <Link
                                    key={page.href}
                                    href={page.href}
                                    aria-current={page.href === current ? 'page' : undefined}
                                    className={`rounded-md px-2.5 py-1.5 text-sm font-medium whitespace-nowrap no-underline ${
                                        page.href === current ? 'bg-code text-fg' : 'text-muted hover:text-fg'
                                    }`}
                                >
                                    {page.label}
                                    {page.href === '/jobs' && !!running_jobs && (
                                        <Badge
                                            n={running_jobs}
                                            label={`${running_jobs} running`}
                                            tone="bg-accent text-accent-fg"
                                        />
                                    )}
                                    {page.href === '/warnings' && !!warnings && (
                                        <Badge
                                            n={warnings}
                                            label={`${warnings} ${warnings === 1 ? 'warning' : 'warnings'} not dismissed`}
                                            tone="bg-warn text-bg"
                                        />
                                    )}
                                </Link>
                            ))}
                        </nav>
                        <LaunchField />
                        <Link
                            href="/settings"
                            className="ml-auto"
                            title={user.login}
                            aria-label={`${user.login}: Settings`}
                        >
                            {user.avatar_url ? (
                                <img src={user.avatar_url} alt="" className="h-7 w-7 rounded-full" />
                            ) : (
                                <span className="inline-grid h-7 w-7 place-items-center rounded-full bg-accent text-xs font-bold text-accent-fg">
                                    {user.login.slice(0, 2).toUpperCase()}
                                </span>
                            )}
                        </Link>
                    </>
                ) : (
                    <span className="ml-auto text-sm text-muted">Sandcastle</span>
                )}
            </header>
            <div className={`mx-auto px-4 py-6 ${wide ? 'max-w-7xl' : 'max-w-3xl'}`}>
                {status && (
                    <p role="status" className="mb-4 rounded-lg border border-border bg-code px-4 py-2 text-sm">
                        {status}
                    </p>
                )}
                <main className={`rounded-xl border border-border bg-card py-7 ${wide ? 'px-4 sm:px-8' : 'px-8'}`}>
                    {children}
                </main>
            </div>
            {job_toast && <JobToast initial={job_toast} />}
        </>
    );
}
