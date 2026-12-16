import { Link, usePage } from '@inertiajs/react';
import type { ReactNode } from 'react';

import JobToast from '@/components/JobToast';
import type { SharedProps } from '@/types/shared';

export default function AppLayout({ children, wide = false }: { children: ReactNode; wide?: boolean }) {
    const { status, user, job_toast, running_jobs } = usePage<SharedProps>().props;

    return (
        <div className={`mx-auto px-4 py-10 ${wide ? 'max-w-7xl' : 'max-w-3xl'}`}>
            <header className="mb-4 flex flex-wrap items-center justify-between gap-4 px-1">
                <nav className="flex items-center gap-4">
                    <Link href="/" className="text-lg font-bold text-fg no-underline">
                        Kitchen
                    </Link>
                    {user && (
                        <>
                            <Link href="/boxes" className="text-sm">
                                Boxes
                            </Link>
                            <Link href="/stats" className="text-sm">
                                Stats
                            </Link>
                            <Link href="/jobs" className="text-sm">
                                Jobs{running_jobs ? ` · ${running_jobs} running` : ''}
                            </Link>
                        </>
                    )}
                </nav>
                {user ? (
                    <span className="flex flex-wrap items-center gap-3 text-sm">
                        {user.avatar_url && <img src={user.avatar_url} alt="" className="h-6 w-6 rounded-full" />}
                        <Link href="/jot">Jot</Link>
                        <Link href="/cleanup">Cleanup</Link>
                        <span>{user.login}</span>
                        <Link href="/sign-out" method="post" as="button" className="px-3 py-1 text-sm">
                            Sign out
                        </Link>
                    </span>
                ) : (
                    <span className="text-sm text-muted">Sandcastle</span>
                )}
            </header>
            {status && (
                <p role="status" className="mb-4 rounded-lg border border-border bg-code px-4 py-2 text-sm">
                    {status}
                </p>
            )}
            <main className={`rounded-xl border border-border bg-card py-7 ${wide ? 'px-4 sm:px-8' : 'px-8'}`}>
                {children}
            </main>
            {job_toast && <JobToast initial={job_toast} />}
        </div>
    );
}
