import { Form, Link } from '@inertiajs/react';

import AppLayout from '@/layouts/AppLayout';
import type { ListedDraft } from '@/types/links';

interface Props {
    drafts: ListedDraft[];
    /** Whether this Kitchen has an X API key. */
    x_ready: boolean;
}

export default function Index({ drafts, x_ready }: Props) {
    return (
        <AppLayout>
            <h1>Preview a link</h1>
            <p className="text-sm text-muted">
                Paste the link of an X post or an article. The Kitchen reads it, shows a summary and proposes a prompt
                for a Box. Nothing is launched.
            </p>
            {!x_ready && (
                <p className="text-sm text-muted">This Kitchen has no X API key, so it cannot read X posts.</p>
            )}
            <Form action="/links" method="post" className="my-4 flex flex-wrap gap-2">
                <label htmlFor="link-url" className="sr-only">
                    Link of an X post or an article
                </label>
                <input
                    id="link-url"
                    name="url"
                    type="url"
                    placeholder="https://x.com/someone/status/1234567890"
                    className="min-w-0 flex-1 rounded-lg border px-3 py-2"
                    autoComplete="off"
                    spellCheck={false}
                    required
                />
                <button type="submit" className="primary">
                    Preview
                </button>
            </Form>
            <h2>Your drafts</h2>
            {drafts.length === 0 ? (
                <p className="text-sm text-muted">No drafts. A draft is kept for seven days.</p>
            ) : (
                <ul>
                    {drafts.map((draft) => (
                        <li key={draft.id}>
                            <Link href={`/links/${draft.id}`}>{draft.title ?? draft.url}</Link>
                        </li>
                    ))}
                </ul>
            )}
        </AppLayout>
    );
}
