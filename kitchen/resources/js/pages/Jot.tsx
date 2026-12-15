import { Form, Link } from '@inertiajs/react';

import AppLayout from '@/layouts/AppLayout';

export default function Jot({ configured }: { configured: boolean }) {
    return (
        <AppLayout>
            <h1>Jot on your Boxes</h1>
            <p>
                Use your automation token to publish to <a href="https://jot.moyn.dev">jot.moyn.dev</a> in your name.
                The Kitchen encrypts it and sends it to your new Boxes and any private Boxes you relaunch. Only you can
                open those Boxes through the Kitchen. Shared Boxes never receive your token.
            </p>
            <p>
                <strong>Only launch code you trust.</strong> Repository scripts, agents and anyone with access to the
                Box or the Kitchen&rsquo;s tenant can read the token and act as you.
            </p>
            <h2>{configured ? 'Token saved' : 'Set up jot'}</h2>
            <p>On a device where you already use jot, create a token that expires in seven days.</p>
            <pre className="overflow-x-auto rounded-lg bg-code p-3 text-sm">
                jot identity automation-token create --server https://jot.moyn.dev --label kitchen --expires-in 168h
            </pre>
            <Form action="/jot" method="put" resetOnSuccess className="my-4 space-y-3">
                {({ errors, processing }) => (
                    <>
                        <label>
                            {configured ? 'New automation token' : 'Automation token'}
                            <input
                                type="password"
                                name="value"
                                required
                                maxLength={4096}
                                autoComplete="off"
                                spellCheck={false}
                            />
                        </label>
                        {errors.value && <p role="alert">{errors.value}</p>}
                        <button type="submit" disabled={processing}>
                            {configured ? 'Replace token' : 'Save token'}
                        </button>
                    </>
                )}
            </Form>
            <p>
                The Kitchen does not renew tokens. After replacing or removing a token, revoke the old one in jot and
                relaunch your Boxes. The Kitchen keeps an encrypted copy for redaction until each Box’s archive expires.
            </p>
            {configured && (
                <Link href="/jot" method="delete" as="button">
                    Remove token
                </Link>
            )}
        </AppLayout>
    );
}
