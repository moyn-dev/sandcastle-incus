import { Form, Link } from '@inertiajs/react';

import AppLayout from '@/layouts/AppLayout';
import type { CliSignInState } from '@/types/cli';

interface Props {
    /** The code the terminal shows. */
    code: string;
    /** What the CLI called itself. */
    name: string;
    state: CliSignInState;
}

export default function Approve({ code, name, state }: Props) {
    return (
        <AppLayout>
            <h1>Sign in {name}</h1>
            {state === 'pending' && (
                <>
                    <p>
                        A terminal asks to launch and reach Boxes as you. Approve only if your terminal shows this code:
                    </p>
                    <p className="text-2xl font-semibold">
                        <code>{code}</code>
                    </p>
                    <p className="text-sm text-muted">
                        If you did not start this, or the code differs, close this page. Approving hands the terminal
                        your GitHub access for one launch.
                    </p>
                    <Form action={`/cli/${code}`} method="post">
                        {({ processing }) => (
                            <button type="submit" disabled={processing} className="primary">
                                Approve
                            </button>
                        )}
                    </Form>
                </>
            )}
            {state === 'approved' && (
                <p role="status">
                    Approved. Go back to your terminal: it continues by itself. You may close this page.
                </p>
            )}
            {state === 'expired' && <p role="alert">This sign-in expired. Start it again in your terminal.</p>}
            <p>
                <Link href="/">Back to your Boxes</Link>
            </p>
        </AppLayout>
    );
}
