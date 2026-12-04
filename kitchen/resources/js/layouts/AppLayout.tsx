import { Link, usePage } from '@inertiajs/react';
import type { ReactNode } from 'react';

interface SharedProps {
    status: string | null;
    [key: string]: unknown;
}

export default function AppLayout({ children }: { children: ReactNode }) {
    const { status } = usePage<SharedProps>().props;

    return (
        <div className="mx-auto max-w-3xl px-4 py-10">
            <header className="mb-4 flex items-baseline justify-between px-1">
                <Link href="/" className="text-lg font-bold text-fg no-underline">
                    Kitchen
                </Link>
                <span className="text-sm text-muted">Sandcastle</span>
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
