import { usePage } from '@inertiajs/react';

import AppLayout from '@/layouts/AppLayout';
import type { SharedProps } from '@/types/shared';

interface Props {
    version: string;
    org: string | null;
    simulated: boolean;
}

export default function Home({ version, org, simulated }: Props) {
    const { user } = usePage<SharedProps>().props;

    return (
        <AppLayout>
            <h1>Kitchen</h1>
            <p>The Kitchen launches a Box for a GitHub repository, issue or pull request, and gives you a way in.</p>
            {user ? (
                <p>
                    Signed in as <strong>{user.login}</strong>.
                </p>
            ) : simulated ? (
                <p>
                    This Kitchen simulates GitHub. Sign in by posting the simulate token and a login to{' '}
                    <code>/auth/simulate</code>.
                </p>
            ) : (
                <>
                    <p className="text-muted">
                        {org
                            ? `For members of ${org} on GitHub.`
                            : 'For members of the Launch Project’s GitHub organization.'}
                    </p>
                    <p>
                        <a
                            href="/auth/github/redirect"
                            className="inline-block rounded-lg bg-accent px-4 py-2 font-semibold text-accent-fg no-underline"
                        >
                            Sign in with GitHub
                        </a>
                    </p>
                </>
            )}
            <p className="text-sm text-muted">
                Version <code>{version}</code>
            </p>
        </AppLayout>
    );
}
