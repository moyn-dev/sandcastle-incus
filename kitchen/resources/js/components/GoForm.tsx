import { Form, router } from '@inertiajs/react';
import { useState } from 'react';

import type { ListPage } from '@/types/boxes';

/**
 * A box for a pasted GitHub URL, `owner/repo#12` or a Markdown link. On a list (`from`) it
 * launches at once and stays on the list (#421), and Open still shows the launch page first.
 */
export default function GoForm({ value = '', from }: { value?: string; from?: ListPage }) {
    const [url, setUrl] = useState(value);
    const [processing, setProcessing] = useState(false);
    const field = (
        <>
            <label htmlFor="go-url" className="sr-only">
                GitHub URL or reference
            </label>
            <input
                id="go-url"
                name="url"
                type="text"
                value={url}
                onChange={(event) => setUrl(event.target.value)}
                placeholder="https://github.com/owner/repo/issues/12 or owner/repo#12"
                className="min-w-0 flex-1 rounded-lg border px-3 py-2"
                autoComplete="off"
                spellCheck={false}
            />
        </>
    );

    if (!from) {
        return (
            <Form action="/go" method="get" className="flex flex-wrap gap-2">
                {field}
                <button type="submit" className="primary">
                    Open
                </button>
            </Form>
        );
    }

    return (
        <form
            className="flex flex-wrap gap-2"
            onSubmit={(event) => {
                event.preventDefault();
                router.post(
                    '/launches',
                    { url, return: from },
                    {
                        preserveScroll: true,
                        onStart: () => setProcessing(true),
                        onFinish: () => setProcessing(false),
                    },
                );
            }}
        >
            {field}
            <button type="submit" className="primary" disabled={processing}>
                Launch
            </button>
            <button type="button" disabled={processing} onClick={() => router.get('/go', { url })}>
                Open
            </button>
        </form>
    );
}
