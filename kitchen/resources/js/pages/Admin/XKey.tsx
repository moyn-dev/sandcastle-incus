import { Form, Link } from '@inertiajs/react';

import AppLayout from '@/layouts/AppLayout';
import type { XKeyProps, XKeySource } from '@/types/x-key';

const SOURCE_WORDS: Record<XKeySource, string> = {
    page: 'The Kitchen uses the key saved on this page.',
    deploy_setting: 'The Kitchen uses the key from the deploy setting KITCHEN_X_BEARER_TOKEN.',
    none: 'The Kitchen has no X key, so it cannot read X posts.',
};

export default function XKey({ source, saved, unreadable, deploy_setting }: XKeyProps) {
    return (
        <AppLayout>
            <h1>X key</h1>
            <p>
                X&rsquo;s app-only Bearer Token lets the Kitchen read X posts for link previews. The Kitchen sends it to
                X&rsquo;s API alone, never to a Box, and shows no part of it again.
            </p>
            <p>{SOURCE_WORDS[source]}</p>
            {saved && (
                <p>
                    Saved by <strong>{saved.set_by_login}</strong> at {saved.set_at}. X accepted it at{' '}
                    {saved.checked_at}.
                </p>
            )}
            {unreadable && (
                <p role="alert">
                    The saved key cannot be read: APP_KEY changed without the old key in APP_PREVIOUS_KEYS. X previews
                    stop until it is fixed. The key is still live at X, so rotate it there and save the new one, or
                    delete it.
                </p>
            )}
            {saved && deploy_setting && (
                <p>KITCHEN_X_BEARER_TOKEN is also set. It is not used until the saved key is deleted.</p>
            )}
            <Form action="/admin/x-key" method="put" resetOnSuccess resetOnError className="my-4 space-y-3">
                {({ errors, processing }) => (
                    <>
                        <label>
                            {saved ? 'New Bearer Token' : 'Bearer Token'}
                            <input
                                type="password"
                                name="bearer_token"
                                required
                                maxLength={4000}
                                autoComplete="new-password"
                                spellCheck={false}
                            />
                        </label>
                        {errors.bearer_token && <p role="alert">{errors.bearer_token}</p>}
                        <button type="submit" disabled={processing}>
                            {saved ? 'Check with X and replace' : 'Check with X and save'}
                        </button>
                    </>
                )}
            </Form>
            <p className="text-sm text-muted">
                The Kitchen asks X&rsquo;s usage endpoint with the key before it saves it, which reads no post.
            </p>
            {saved && (
                <Link href="/admin/x-key" method="delete" as="button">
                    Delete the saved key
                </Link>
            )}
        </AppLayout>
    );
}
