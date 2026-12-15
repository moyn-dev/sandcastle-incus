import { Form, Link } from '@inertiajs/react';

import AppLayout from '@/layouts/AppLayout';
import type { CliApprovalState, CliSignIn } from '@/types/cli';

interface Props {
    state: CliApprovalState;
    /** The sign-in the typed code found. */
    sign_in: CliSignIn | null;
    /** The code `sc`'s link carried, to check against the terminal before approving. */
    code: string | null;
    /** Why the typed code found nothing. */
    error: string | null;
}

export default function Approve({ state, sign_in, code, error }: Props) {
    return (
        <AppLayout>
            {state === 'enter_code' && (
                <>
                    <h1>Sign in a terminal</h1>
                    <p>
                        {code
                            ? 'Check that your terminal shows this code, then approve.'
                            : 'Type the code your terminal shows.'}{' '}
                        The terminal can then launch and reach Boxes as you, with your GitHub access for one launch.
                    </p>
                    {error && <p role="alert">{error}</p>}
                    <Form action="/cli" method="post" className="flex flex-wrap gap-2">
                        {({ processing }) => (
                            <>
                                <label htmlFor="cli-code" className="sr-only">
                                    Code
                                </label>
                                <input
                                    id="cli-code"
                                    name="code"
                                    type="text"
                                    placeholder="BCDF-GHJK"
                                    defaultValue={code ?? ''}
                                    className="min-w-0 flex-1 rounded-lg border px-3 py-2 font-mono uppercase"
                                    autoComplete="off"
                                    autoCapitalize="characters"
                                    spellCheck={false}
                                    required
                                />
                                <button type="submit" disabled={processing} className="primary">
                                    Approve
                                </button>
                            </>
                        )}
                    </Form>
                    <p className="text-sm text-muted">
                        Approve only a code from a terminal you started yourself. Never approve a code or a link someone
                        sent you.
                    </p>
                </>
            )}
            {state === 'approved' && (
                <>
                    <h1>Terminal signed in</h1>
                    <p role="status">Go back to your terminal: it continues by itself. You may close this page.</p>
                </>
            )}
            {state === 'expired' && (
                <>
                    <h1>Sign-in expired</h1>
                    <p role="alert">Start it again in your terminal.</p>
                </>
            )}
            {sign_in && (
                <p className="text-sm text-muted">
                    Asked for by a program calling itself &ldquo;{sign_in.name}&rdquo;, started{' '}
                    {new Date(sign_in.started_at).toLocaleString()}.
                </p>
            )}
            <p>
                <Link href="/">Back to your Boxes</Link>
            </p>
        </AppLayout>
    );
}
