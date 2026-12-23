import { useEffect, useRef, useState } from 'react';

import BoxIcon, { iconButton } from './BoxIcon';
import PairingQrCode from './PairingQrCode';
import type { T3, useT3 } from './useT3';
import When from './When';

interface Props {
    /** The Box's visible ID. */
    id: string;
    machine: string;
    close: () => void;
    t3: ReturnType<typeof useT3>;
    countdown: string | null;
}

function CopyLink({ url }: { url: string }) {
    const [label, setLabel] = useState('Copy link');
    return (
        <button
            className="px-3 py-1.5"
            onClick={async () => {
                try {
                    await navigator.clipboard.writeText(url);
                    setLabel('Copied');
                } catch {
                    setLabel('Copy failed. Copy the browser link above.');
                }
            }}
        >
            {label}
        </button>
    );
}

function Details({ state, t3, countdown }: Pick<Props, 't3' | 'countdown'> & { state: T3 }) {
    const { pending, mutate } = t3;
    const links = countdown && state.links;
    return (
        <>
            <h3 className="mb-3 text-base font-semibold">Link a device</h3>
            {links ? (
                <div className="overflow-hidden rounded-xl border border-accent/40 bg-accent/5">
                    <div className="flex flex-wrap items-center gap-4 p-4">
                        <div className="w-48 [&_figcaption]:hidden">
                            <PairingQrCode key={links.pairing_url} url={links.pairing_url} />
                        </div>
                        <div className="min-w-36 flex-1">
                            <strong>Scan with the T3 app</strong>
                            <p className="text-muted">Use a device on your tailnet. This link works once.</p>
                            <a href={links.pairing_url} target="_blank" rel="noreferrer">
                                Pair this browser
                            </a>
                        </div>
                    </div>
                    <div className="border-t border-dashed border-accent/40 p-4">
                        <strong className="tabular-nums text-accent">{countdown}</strong>
                        <div className="mt-3 flex flex-wrap items-center gap-3">
                            <CopyLink key={links.pairing_url} url={links.pairing_url} />
                            <a href={links.app_link}>Open in T3 app</a>
                            <button
                                className="ml-auto border-none bg-transparent p-1 text-bad"
                                disabled={pending}
                                onClick={() => mutate('revoke')}
                            >
                                Revoke
                            </button>
                        </div>
                    </div>
                </div>
            ) : (
                <div className="rounded-xl border border-dashed border-border bg-bg p-4">
                    <strong>No unused link</strong>
                    <p className="text-muted">A new link works once and expires after 15 minutes.</p>
                    <button
                        disabled={pending}
                        className="primary inline-flex items-center gap-2"
                        onClick={() => mutate('create')}
                    >
                        <BoxIcon name="link" />
                        Create link
                    </button>
                </div>
            )}
            <h3 className="mt-7 flex justify-between border-b border-border pb-2 text-base font-semibold">
                Devices <span className="text-muted">{state.devices.length}</span>
            </h3>
            {!state.devices.length && <p className="text-muted">No devices linked yet.</p>}
            {state.devices.map((d) => (
                <div key={d.id} className="flex items-center gap-3 border-b border-border py-3">
                    <span className="rounded-lg bg-code p-2">
                        <BoxIcon name={/phone|mobile|tablet/i.test(d.device_type ?? '') ? 'phone' : 'laptop'} />
                    </span>
                    <div className="min-w-0 flex-1 wrap-anywhere">
                        <strong>{d.label}</strong>
                        <div className="text-muted">
                            {d.linked_at && (
                                <>
                                    Linked <When at={d.linked_at} /> ·{' '}
                                </>
                            )}
                            {d.connected ? (
                                <span className="text-ok">Connected now</span>
                            ) : d.last_active_at ? (
                                <>
                                    Active <When at={d.last_active_at} />
                                </>
                            ) : (
                                'Offline'
                            )}
                        </div>
                    </div>
                    <button
                        disabled={pending}
                        title="Disconnect"
                        aria-label={`Disconnect ${d.label}`}
                        className={`${iconButton} hover:text-bad!`}
                        onClick={() => {
                            if (window.confirm(`Disconnect ${d.label}? It will need to pair again.`))
                                void mutate({ disconnect: d.id });
                        }}
                    >
                        <BoxIcon name="x" />
                    </button>
                </div>
            ))}
            <h3 className="mt-7 flex justify-between border-b border-border pb-2 text-base font-semibold">
                Threads <span className="text-muted">{state.threads.length}</span>
            </h3>
            {!state.threads.length && <p className="text-muted">No threads yet.</p>}
            {state.threads.map((thread) => (
                <div key={thread.id} className="flex items-center gap-3 border-b border-border py-3">
                    <span className="rounded-lg bg-code p-2">
                        <BoxIcon name="thread" />
                    </span>
                    <strong className="min-w-0 flex-1 wrap-anywhere">{thread.title}</strong>
                    <span
                        className={`rounded-full px-2 py-1 text-xs font-semibold capitalize ${thread.state === 'waiting' ? 'bg-orange-500/15 text-orange-800 dark:text-orange-300' : thread.state === 'working' ? 'bg-ok/10 text-ok' : 'bg-code text-muted'}`}
                    >
                        {thread.state}
                    </span>
                </div>
            ))}
        </>
    );
}

export default function T3Sheet({ id, machine, close, t3, countdown }: Props) {
    const dialog = useRef<HTMLDialogElement>(null);
    useEffect(() => {
        const element = dialog.current;
        element?.showModal();
        return () => element?.close();
    }, []);
    return (
        <dialog
            ref={dialog}
            aria-labelledby="t3-title"
            onCancel={close}
            onClick={(event) => {
                if (event.target === event.currentTarget) close();
            }}
            className="fixed inset-y-0 right-0 left-auto m-0 h-dvh max-h-none w-full max-w-lg bg-card text-sm text-fg shadow-2xl backdrop:bg-black/40"
        >
            <div className="min-h-full">
                <header className="sticky top-0 z-10 flex items-center justify-between gap-4 border-b border-border bg-card px-6 py-5">
                    <div className="min-w-0">
                        <h2 className="m-0 text-xl" id="t3-title">
                            T3 links
                        </h2>
                        <div className="font-mono text-muted wrap-anywhere">
                            <span className="mr-2 text-accent">{id}</span>
                            {machine}
                        </div>
                    </div>
                    <button aria-label="Close" title="Close" className={iconButton} onClick={close}>
                        <BoxIcon name="x" />
                    </button>
                </header>
                <div className="p-6">
                    {t3.error && (
                        <p role="alert" className="text-bad">
                            {t3.error}
                        </p>
                    )}
                    {t3.pending && <p role="status">Updating T3…</p>}
                    {t3.state === undefined ? (
                        <p role="status">Checking T3…</p>
                    ) : t3.state === null ? (
                        <p role="alert">T3 is unavailable. Retrying…</p>
                    ) : (
                        <>
                            {t3.failures > 0 && (
                                <p role="status" className="text-muted">
                                    T3 did not answer the last read. Retrying…
                                </p>
                            )}
                            <Details state={t3.state} t3={t3} countdown={countdown} />
                        </>
                    )}
                </div>
            </div>
        </dialog>
    );
}
