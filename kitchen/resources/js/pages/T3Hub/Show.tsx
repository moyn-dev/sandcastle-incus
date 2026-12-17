import { Link, router, useForm } from '@inertiajs/react';
import { useState, type FormEvent } from 'react';

import AppLayout from '@/layouts/AppLayout';

type HubAccess = 'auto_accept_edits' | 'read_only' | 'approval_required' | 'full_access';

/** Where a Box stands in the hub, read from the hub's T3 when the page loaded. */
type HubLink =
    | { state: 'not_linked' }
    | { state: 'linked'; environment_id: string }
    | { state: 'waiting'; environment_id: string }
    | { state: 'broken'; environment_id: string; error: string };

interface HubBox {
    machine: string;
    label: string;
    /** The person's own Box; other people's appear when the hub links to them, to be unlinked. */
    mine: boolean;
    running: boolean;
    /** Whether the Box has an HTTPS address: T3 links only over HTTPS. */
    https: boolean;
    /** `null` when the hub's links could not be read, or the Box has no HTTPS address. */
    link: HubLink | null;
}

interface Props {
    hub: { machine: string; label: string; auto_link: boolean; access: HubAccess; running: boolean } | null;
    /** The person's own running Boxes that only they reach, and the hub. */
    candidates: { machine: string; label: string }[];
    accesses: HubAccess[];
    boxes: HubBox[];
    links_error: string | null;
    sandcastle_error: string | null;
}

const ACCESS_LABELS: Record<HubAccess, string> = {
    auto_accept_edits: 'Auto-accept edits (recommended)',
    read_only: 'Read only',
    approval_required: 'Approval required',
    full_access: 'Full access',
};

function LinkState({ box }: { box: HubBox }) {
    if (!box.https) return <span className="text-muted">no HTTPS address</span>;
    if (!box.link) return <span className="text-muted">unknown</span>;
    switch (box.link.state) {
        case 'linked':
            return <span className="text-ok">Linked</span>;
        case 'waiting':
            return <span className="text-muted">Stopped, waits</span>;
        case 'broken':
            return (
                <span className="text-bad" title={box.link.error}>
                    Revoked on the Box
                </span>
            );
        case 'not_linked':
            return <span className="text-muted">Not linked</span>;
    }
}

/** A button that posts or deletes and says so while the request runs. */
function Action({ label, busyLabel, run }: { label: string; busyLabel: string; run: (done: () => void) => void }) {
    const [busy, setBusy] = useState(false);
    return (
        <button
            type="button"
            disabled={busy}
            onClick={() => {
                setBusy(true);
                run(() => setBusy(false));
            }}
        >
            {busy ? busyLabel : label}
        </button>
    );
}

function BoxAction({ box }: { box: HubBox }) {
    const path = `/t3-hub/links/${box.machine}`;
    const options = (done: () => void) => ({ preserveScroll: true, onFinish: done });
    if (!box.mine) {
        return box.link && box.link.state !== 'not_linked' ? (
            <Action label="Unlink" busyLabel="Unlinking…" run={(done) => router.delete(path, options(done))} />
        ) : null;
    }
    if (box.link && box.link.state !== 'not_linked') {
        return box.link.state === 'broken' ? (
            <Action label="Relink" busyLabel="Linking…" run={(done) => router.post(path, {}, options(done))} />
        ) : (
            <Action label="Unlink" busyLabel="Unlinking…" run={(done) => router.delete(path, options(done))} />
        );
    }
    if (!box.running || !box.https || !box.link) return null;
    return <Action label="Link" busyLabel="Linking…" run={(done) => router.post(path, {}, options(done))} />;
}

function Settings({ hub, candidates, accesses }: Pick<Props, 'hub' | 'candidates' | 'accesses'>) {
    const form = useForm({
        machine: hub?.machine ?? candidates[0]?.machine ?? '',
        auto_link: hub?.auto_link ?? true,
        access: hub?.access ?? ('auto_accept_edits' as HubAccess),
    });
    const submit = (event: FormEvent) => {
        event.preventDefault();
        form.put('/t3-hub', { preserveScroll: true });
    };

    return (
        <form onSubmit={submit} className="flex flex-col gap-3 rounded-xl border border-border px-5 py-4">
            <label>
                Hub
                <select value={form.data.machine} onChange={(event) => form.setData('machine', event.target.value)}>
                    {candidates.map((candidate) => (
                        <option key={candidate.machine} value={candidate.machine}>
                            {candidate.machine} · {candidate.label}
                        </option>
                    ))}
                </select>
            </label>
            {form.errors.machine && <p className="text-bad">{form.errors.machine}</p>}
            <p className="text-sm text-muted">
                Only you can reach your hub, for example your personal jot, so nobody else drives your Boxes
                through it.
                {hub?.running && (
                    <>
                        {' '}
                        <a href={`/boxes/${hub.machine}/t3/open`} target="_blank" rel="noreferrer">
                            Open the hub in T3
                        </a>
                    </>
                )}
            </p>
            <label className="flex items-start gap-2">
                <input
                    type="checkbox"
                    checked={form.data.auto_link}
                    onChange={(event) => form.setData('auto_link', event.target.checked)}
                />
                <span>
                    Link new Boxes automatically{' '}
                    <span className="text-sm text-muted">
                        Every Box you launch joins this hub. You can opt out per Launch.
                    </span>
                </span>
            </label>
            <label>
                What the hub&rsquo;s agents may do on a Box
                <select
                    value={form.data.access}
                    onChange={(event) => form.setData('access', event.target.value as HubAccess)}
                >
                    {accesses.map((access) => (
                        <option key={access} value={access}>
                            {ACCESS_LABELS[access]}
                        </option>
                    ))}
                </select>
            </label>
            <p role="note" className="rounded border-l-4 border-bad bg-code px-3 py-2 text-sm">
                The hub&rsquo;s agents can work on every linked Box. Whoever controls the hub controls them all.
            </p>
            <div className="flex flex-wrap gap-3">
                <button type="submit" className="primary" disabled={form.processing || candidates.length === 0}>
                    {hub ? 'Save' : 'Make it my hub'}
                </button>
                {hub && (
                    <Link href="/t3-hub" method="delete" as="button">
                        No hub
                    </Link>
                )}
            </div>
        </form>
    );
}

/** The T3 hub (#445): one Box whose agents can work on all of a person's other Boxes. */
export default function Show({ hub, candidates, accesses, boxes, links_error, sandcastle_error }: Props) {
    const linked = boxes.filter((box) => box.link && box.link.state !== 'not_linked').length;

    return (
        <AppLayout>
            <h1>T3 hub</h1>
            <p>
                Your hub is one Box whose agents can work on all your other Boxes. Pair your browser with the hub once.
                Its agents reach every linked Box. Links stay on the tailnet.
            </p>
            {sandcastle_error && <p role="alert">{sandcastle_error}</p>}
            {candidates.length === 0 && !hub ? (
                <p className="text-muted">
                    Launch a Box only you can reach first, for example your personal jot. Only you can reach your hub,
                    so nobody else drives your Boxes through it.
                </p>
            ) : (
                <Settings hub={hub} candidates={candidates} accesses={accesses} />
            )}
            {hub && (
                <section className="mt-6">
                    <div className="flex flex-wrap items-center justify-between gap-3">
                        <h2 className="my-0">
                            Linked Boxes ({linked} of {boxes.length})
                        </h2>
                        <Action
                            label="Link all my Boxes"
                            busyLabel="Linking…"
                            run={(done) => router.post('/t3-hub/links', {}, { preserveScroll: true, onFinish: done })}
                        />
                    </div>
                    {links_error && <p role="alert">{links_error}</p>}
                    <table className="w-full">
                        <thead>
                            <tr>
                                <th className="text-left">Box</th>
                                <th className="text-left">Repository</th>
                                <th className="text-left">Link</th>
                                <th />
                            </tr>
                        </thead>
                        <tbody>
                            {boxes.map((box) => (
                                <tr key={box.machine}>
                                    <td className="font-mono">{box.machine}</td>
                                    <td>{box.label}</td>
                                    <td>
                                        <LinkState box={box} />
                                    </td>
                                    <td className="text-right">
                                        <BoxAction box={box} />
                                    </td>
                                </tr>
                            ))}
                        </tbody>
                    </table>
                </section>
            )}
        </AppLayout>
    );
}
