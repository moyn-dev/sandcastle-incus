import { Form, Link } from '@inertiajs/react';

import PairingQrCode, { usePairingPoll } from '@/components/PairingQrCode';
import AppLayout from '@/layouts/AppLayout';
import type { Target } from '@/types/boxes';

interface Props {
    box: { machine: string; target: Target; title: string | null };
    /** The links this person asked for, while the pairing link is valid. */
    links: { pairing_url: string; app_link: string; minutes_left: number } | null;
}

export default function Pairing({ box, links }: Props) {
    usePairingPoll(links !== null);

    return (
        <AppLayout>
            <h1>Pair with {box.machine}</h1>
            <p>
                <a href={box.target.github_url}>{box.target.label}</a>
                {box.title && <> &middot; {box.title}</>}
            </p>
            {links ? (
                <section aria-label="Open the Box">
                    <p>
                        <a href={links.pairing_url} target={box.machine} rel="noreferrer">
                            Pair this browser with the Box&rsquo;s T3
                        </a>{' '}
                        (the link is valid for {links.minutes_left} more{' '}
                        {links.minutes_left === 1 ? 'minute' : 'minutes'}
                        ).
                    </p>
                    <p>
                        Or <a href={links.app_link}>add the Box to the T3 desktop app</a>.
                    </p>
                    <PairingQrCode key={links.pairing_url} url={links.pairing_url} />
                </section>
            ) : (
                <p className="text-muted">A pairing link is valid for 15 minutes. Ask the Box for a new one.</p>
            )}
            <Form action={`/boxes/${box.machine}/pairing`} method="post">
                {({ processing }) => (
                    <button type="submit" disabled={processing} className="primary">
                        {processing ? 'Asking the Box…' : 'New pairing link'}
                    </button>
                )}
            </Form>
            <p>
                <Link href="/boxes">Back to the Boxes</Link>
            </p>
        </AppLayout>
    );
}
