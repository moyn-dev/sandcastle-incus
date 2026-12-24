import { router, usePage } from '@inertiajs/react';
import { useState } from 'react';

import type { ListPage } from '@/types/boxes';

/** The page a launch from the header returns to: the one it came from, or else the Dashboard. */
export function returnTo(url: string): ListPage {
    const [path, query = ''] = url.split('?');
    if (path === '/jobs' || path === '/settings') return path;
    if (path === '/tools')
        return new URLSearchParams(query).get('boxes') === 'others' ? '/tools?boxes=others' : '/tools';
    if (path !== '/') return '/';
    const view = new URLSearchParams(query).get('view');
    return view === 'mine' || view === 'others' || view === 'deleted' ? `/?view=${view}` : '/';
}

/**
 * The header's launch field (#428): Enter launches the pasted GitHub URL or `owner/repo#12` at
 * once, and the person stays where they are (#421). A refusal is that page's flash.
 */
export default function LaunchField() {
    const { url: page } = usePage();
    const [url, setUrl] = useState('');
    const [processing, setProcessing] = useState(false);

    return (
        <form
            role="search"
            className="relative order-last w-full min-w-0 md:order-none md:max-w-xl md:flex-1"
            onSubmit={(event) => {
                event.preventDefault();
                if (!url.trim()) return;
                router.post(
                    '/launches',
                    { url, return: returnTo(page) },
                    {
                        preserveScroll: true,
                        onStart: () => setProcessing(true),
                        onFinish: () => setProcessing(false),
                        onSuccess: () => setUrl(''),
                    },
                );
            }}
        >
            <svg
                aria-hidden="true"
                width="16"
                height="16"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                className="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-muted"
            >
                <circle cx="11" cy="11" r="7" />
                <path d="M20 20l-3.5-3.5" />
            </svg>
            <label htmlFor="launch-url" className="sr-only">
                Launch a Box: GitHub URL or owner/repo#12
            </label>
            <input
                id="launch-url"
                name="url"
                type="text"
                value={url}
                onChange={(event) => setUrl(event.target.value)}
                placeholder="Launch a Box: GitHub URL or owner/repo#12"
                className="mt-0 w-full rounded-lg border border-border bg-card py-2 pr-16 pl-9"
                autoComplete="off"
                spellCheck={false}
                disabled={processing}
            />
            <kbd className="pointer-events-none absolute top-1/2 right-2 -translate-y-1/2 rounded border border-border bg-code px-1.5 font-mono text-xs text-muted">
                Enter
            </kbd>
        </form>
    );
}
