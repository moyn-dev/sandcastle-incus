import { Link } from '@inertiajs/react';

import GoForm from '@/components/GoForm';
import AppLayout from '@/layouts/AppLayout';

interface Props {
    /** What was pasted. */
    url: string;
    /** Why it leads to no launch page. */
    error: string;
}

export default function Show({ url, error }: Props) {
    return (
        <AppLayout>
            <h1>Not a Launch Target</h1>
            <p role="alert">{error}</p>
            {url && (
                <p>
                    You pasted <code>{url}</code>.
                </p>
            )}
            <GoForm value={url} />
            <p className="text-sm text-muted">
                A repository, an issue or a pull request: its GitHub URL, a reference such as <code>owner/repo#12</code>{' '}
                or <code>owner/repo</code>, or a Markdown link to one.
            </p>
            <p>
                <Link href="/">Back to your Boxes</Link>
            </p>
        </AppLayout>
    );
}
