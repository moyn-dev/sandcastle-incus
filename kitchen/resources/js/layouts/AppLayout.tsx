import { Link, usePage } from '@inertiajs/react';
import type { ReactNode } from 'react';

import JobToast from '@/components/JobToast';
import LaunchField from '@/components/LaunchField';
import type { SharedProps } from '@/types/shared';

const PAGES = [
    { href: '/', label: 'Dashboard' },
    { href: '/stats', label: 'Statistics' },
    { href: '/t3-hub', label: 'T3 hub' },
    { href: '/jobs', label: 'Jobs' },
    { href: '/settings', label: 'Settings' },
] as const;

/** The page the URL is on, for the navigation: `/jobs/12` is under Jobs, `/stats/sessions/3` under Statistics, a Box's pages under the Dashboard. */
function section(url: string): string {
    const path = url.split('?')[0];
    if (path.startsWith('/stats')) return '/stats';
    if (path.startsWith('/t3-hub')) return '/t3-hub';
    if (path.startsWith('/jobs')) return '/jobs';
    if (path.startsWith('/settings')) return '/settings';
    return '/';
}

export default function AppLayout({ children, wide = false }: { children: ReactNode; wide?: boolean }) {
    const { status, user, job_toast, running_jobs } = usePage<SharedProps>().props;
    const { url } = usePage();
    const current = section(url);

    return (
        <>
            <header className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b border-border bg-card px-5 py-2.5">
                <Link href="/" className="text-lg font-extrabold text-fg no-underline">
                    Kitchen
                </Link>
                {user ? (
                    <>
                        <nav aria-label="Pages" className="flex items-center gap-1">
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
                                        <span
                                            className="ml-1.5 rounded-full bg-accent px-1.5 text-xs font-bold text-accent-fg"
                                            title={`${running_jobs} running`}
                                        >
                                            {running_jobs}
                                        </span>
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
