import { router, useForm } from '@inertiajs/react';
import { useEffect, useState, type FormEvent } from 'react';

import BoxIcon from '@/components/BoxIcon';
import T3Sheet from '@/components/T3Sheet';
import { remaining, useT3 } from '@/components/useT3';
import usePollWhile from '@/hooks/usePollWhile';
import AppLayout from '@/layouts/AppLayout';

type HubAccess = 'auto_accept_edits' | 'read_only' | 'approval_required' | 'full_access';

/** Where a Box stands in the hub, read from the hub's T3. */
type HubLink =
    | { state: 'not_linked' }
    | { state: 'linked'; environment_id: string }
    | { state: 'waiting'; environment_id: string }
    | { state: 'broken'; environment_id: string; error: string };

/** What the Kitchen is doing, or last did, to a row: it links and unlinks in the background. */
type Attempt =
    | { state: 'linking' }
    | { state: 'unlinking' }
    | { state: 'done'; message: string }
    | { state: 'skipped'; message: string }
    | { state: 'failed'; message: string };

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
    attempt: Attempt | null;
}

/** How far the last Link all got. */
interface Progress {
    hub: string;
    total: number;
    pending: number;
    linked: number;
    skipped: number;
    failed: number;
}

interface Props {
    hub: { machine: string; label: string; auto_link: boolean; access: HubAccess; running: boolean } | null;
    /** The person's own running Boxes that only they reach, and the hub. */
    candidates: { machine: string; label: string }[];
    accesses: HubAccess[];
    boxes: HubBox[];
    progress: Progress | null;
    links_error: string | null;
    sandcastle_error: string | null;
}

const ACCESS_LABELS: Record<HubAccess, string> = {
    auto_accept_edits: 'Auto-accept edits (recommended)',
    read_only: 'Read only',
    approval_required: 'Approval required',
    full_access: 'Full access',
};

/** What the page reloads while a row is pending, and after each action. */
const ROWS = ['boxes', 'progress', 'links_error', 'hub'];

/** Every action stays on the page: no reload, no jump to the top. */
const IN_PLACE = { preserveState: true, preserveScroll: true } as const;

const pending = (attempt: Attempt | null) => attempt?.state === 'linking' || attempt?.state === 'unlinking';

function Spinner() {
    return (
        <svg className="inline-block size-4 animate-spin align-[-3px]" viewBox="0 0 24 24" fill="none" aria-hidden>
            <circle cx="12" cy="12" r="9" stroke="currentColor" strokeOpacity="0.25" strokeWidth="3" />
            <path d="M21 12a9 9 0 0 0-9-9" stroke="currentColor" strokeWidth="3" strokeLinecap="round" />
        </svg>
    );
}

/** Where the hub's T3 says the Box stands. */
function Linked({ box }: { box: HubBox }) {
    if (!box.https) return <span className="text-muted">No HTTPS address</span>;
    if (!box.link) return <span className="text-muted">{box.running ? 'Unknown' : 'Stopped'}</span>;
    switch (box.link.state) {
        case 'linked':
            return <span className="text-ok">Linked</span>;
        case 'waiting':
            return box.running ? (
                <span className="text-bad">Linked, not answering</span>
            ) : (
                <span className="text-muted">Linked, stopped</span>
            );
        case 'broken':
            return (
                <span className="text-bad" title={box.link.error}>
                    Revoked on the Box
                </span>
            );
        case 'not_linked':
            return <span className="text-muted">{box.running ? 'Not linked' : 'Stopped'}</span>;
    }
}

function LinkState({ box, clicked }: { box: HubBox; clicked: Attempt['state'] | undefined }) {
    const state = clicked ?? box.attempt?.state;
    if (state === 'linking' || state === 'unlinking') {
        return (
            <span className="inline-flex items-center gap-2" role="status">
                <Spinner />
                {state === 'linking' ? 'Linking…' : 'Unlinking…'}
            </span>
        );
    }
    const attempt = box.attempt;
    // T3's word wins once it says linked: a failure noted earlier is then out of date.
    const note =
        attempt && attempt.state !== 'linking' && attempt.state !== 'unlinking' && attempt.state !== 'done'
            ? attempt
            : null;
    if (note && box.link?.state !== 'linked') {
        return (
            <span className="flex flex-col">
                <span className={note.state === 'failed' ? 'text-bad' : 'text-muted'}>
                    {note.state === 'failed' ? 'Failed' : 'Passed over'}
                </span>
                <span className="text-sm text-muted">{note.message}</span>
            </span>
        );
    }
    return <Linked box={box} />;
}

function BoxAction({
    box,
    busy,
    run,
}: {
    box: HubBox;
    busy: boolean;
    run: (box: HubBox, verb: 'link' | 'unlink') => void;
}) {
    const linked = box.link && box.link.state !== 'not_linked';
    const button = (label: string, verb: 'link' | 'unlink') => (
        <button type="button" disabled={busy} onClick={() => run(box, verb)}>
            {label}
        </button>
    );
    if (!box.mine) return linked ? button('Unlink', 'unlink') : null;
    if (linked) return box.link?.state === 'broken' ? button('Relink', 'link') : button('Unlink', 'unlink');
    if (!box.running || !box.https || !box.link) return null;
    return button(box.attempt?.state === 'failed' ? 'Try again' : 'Link', 'link');
}

function HubPairing({ machine }: { machine: string }) {
    const [open, setOpen] = useState(false);
    const [now, setNow] = useState(Date.now);
    const t3 = useT3(machine, open, open);
    usePollWhile(open, ROWS);

    useEffect(() => {
        if (!open) return;
        const timer = window.setInterval(() => setNow(Date.now()), 1000);
        return () => window.clearInterval(timer);
    }, [open]);

    return (
        <div className="mt-4 flex flex-wrap items-center gap-3">
            <button
                type="button"
                className="inline-flex items-center gap-2"
                disabled={t3.pending}
                onClick={() => {
                    setNow(Date.now());
                    setOpen(true);
                    void t3.mutate('create');
                }}
            >
                <BoxIcon name="phone" />
                Pair iPhone
            </button>
            <span className="text-sm text-muted">
                Scan a one-use QR code for <strong>{machine}</strong> on your tailnet.
            </span>
            {open && (
                <T3Sheet
                    id="Hub"
                    machine={machine}
                    t3={t3}
                    countdown={remaining(t3.state, now)}
                    close={() => {
                        setOpen(false);
                        t3.reset();
                    }}
                />
            )}
        </div>
    );
}

function Settings({ hub, candidates, accesses }: Pick<Props, 'hub' | 'candidates' | 'accesses'>) {
    const form = useForm({
        machine: hub?.machine ?? candidates[0]?.machine ?? '',
        auto_link: hub?.auto_link ?? true,
        access: hub?.access ?? ('auto_accept_edits' as HubAccess),
    });
    const [clearing, setClearing] = useState(false);
    const submit = (event: FormEvent) => {
        event.preventDefault();
        form.put('/t3-hub', IN_PLACE);
    };
    const clear = () =>
        router.delete('/t3-hub', { ...IN_PLACE, onStart: () => setClearing(true), onFinish: () => setClearing(false) });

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
                Only you can reach your hub, for example your personal jot, so nobody else drives your Boxes through it.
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
                    className="mt-1"
                    checked={form.data.auto_link}
                    onChange={(event) => form.setData('auto_link', event.target.checked)}
                />
                <span>
                    Link new Boxes automatically
                    <span className="block text-sm font-normal text-muted">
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
            <div className="flex flex-wrap items-center gap-3">
                <button type="submit" className="primary" disabled={form.processing || candidates.length === 0}>
                    {form.processing && <Spinner />} {hub ? 'Save' : 'Make it my hub'}
                </button>
                {hub && (
                    <button type="button" disabled={clearing} onClick={clear}>
                        {clearing && <Spinner />} No hub
                    </button>
                )}
                {form.recentlySuccessful && (
                    <span className="text-sm text-ok" role="status">
                        Saved
                    </span>
                )}
            </div>
        </form>
    );
}

function ProgressLine({ progress }: { progress: Progress }) {
    const finished = progress.total - progress.pending;
    const parts = [`${progress.linked} linked`];
    if (progress.skipped) parts.push(`${progress.skipped} passed over`);
    if (progress.failed) parts.push(`${progress.failed} failed`);
    return (
        <p role="status" className="flex items-center gap-2 text-sm">
            {progress.pending > 0 && <Spinner />}
            Link all into {progress.hub}: {finished} of {progress.total} Boxes finished · {parts.join(' · ')}
        </p>
    );
}

/** The T3 hub (#445): one Box whose agents can work on all of a person's other Boxes. */
export default function Show({ hub, candidates, accesses, boxes, progress, links_error, sandcastle_error }: Props) {
    // A row the person just clicked shows its spinner before the server's answer says it is pending.
    const [clicked, setClicked] = useState<Record<string, Attempt['state']>>({});
    const [linkingAll, setLinkingAll] = useState(false);
    const busy = (box: HubBox) => box.machine in clicked || pending(box.attempt);
    const anyPending = boxes.some((box) => pending(box.attempt));
    usePollWhile(anyPending, ROWS);

    const run = (box: HubBox, verb: 'link' | 'unlink') => {
        const path = `/t3-hub/links/${box.machine}`;
        const options = {
            ...IN_PLACE,
            onStart: () =>
                setClicked((rows) => ({ ...rows, [box.machine]: verb === 'link' ? 'linking' : 'unlinking' })),
            onFinish: () =>
                setClicked((rows) => {
                    const rest = { ...rows };
                    delete rest[box.machine];
                    return rest;
                }),
        };
        if (verb === 'link') router.post(path, {}, options);
        else router.delete(path, options);
    };
    const linkAll = () =>
        router.post(
            '/t3-hub/links',
            {},
            { ...IN_PLACE, onStart: () => setLinkingAll(true), onFinish: () => setLinkingAll(false) },
        );

    const linked = boxes.filter((box) => box.link && box.link.state !== 'not_linked').length;
    const allBusy = linkingAll || (progress?.pending ?? 0) > 0;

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
            {hub && !sandcastle_error && !hub.running && (
                <p className="text-muted">Start {hub.machine} and refresh this page to pair your iPhone.</p>
            )}
            {hub?.running && candidates.some((candidate) => candidate.machine === hub.machine) && (
                <HubPairing key={hub.machine} machine={hub.machine} />
            )}
            {hub && (
                <section className="mt-6">
                    <div className="flex flex-wrap items-center justify-between gap-3">
                        <h2 className="my-0">
                            Linked Boxes ({linked} of {boxes.length})
                        </h2>
                        <button type="button" disabled={allBusy} onClick={linkAll}>
                            {allBusy && <Spinner />} {allBusy ? 'Linking…' : 'Link all my Boxes'}
                        </button>
                    </div>
                    {progress && <ProgressLine progress={progress} />}
                    {links_error && <p role="alert">{links_error}</p>}
                    <div className="overflow-x-auto">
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
                                    <tr key={box.machine} aria-busy={busy(box)}>
                                        <td className="font-mono">{box.machine}</td>
                                        <td>{box.label}</td>
                                        <td>
                                            <LinkState box={box} clicked={clicked[box.machine]} />
                                        </td>
                                        <td className="text-right">
                                            <BoxAction box={box} busy={busy(box)} run={run} />
                                        </td>
                                    </tr>
                                ))}
                            </tbody>
                        </table>
                    </div>
                </section>
            )}
        </AppLayout>
    );
}
