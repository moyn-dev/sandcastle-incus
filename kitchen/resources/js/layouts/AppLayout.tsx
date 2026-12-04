import { Link, usePage } from '@inertiajs/react';
import type { ReactNode } from 'react';

import type { SharedProps } from '@/types/shared';

export default function AppLayout({ children }: { children: ReactNode }) {
    const { status, user } = usePage<SharedProps>().props;

    return (
        <div className="mx-auto max-w-3xl px-4 py-10">
            <header className="mb-4 flex items-center justify-between gap-4 px-1">
                <Link href="/" className="text-lg font-bold text-fg no-underline">
                    Kitchen
                </Link>
                {user ? (
                    <span className="flex items-center gap-3 text-sm">
                        {user.avatar_url && <img src={user.avatar_url} alt="" className="h-6 w-6 rounded-full" />}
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
            <main className="rounded-xl border border-border bg-card px-8 py-7">{children}</main>
        </div>
    );
}
