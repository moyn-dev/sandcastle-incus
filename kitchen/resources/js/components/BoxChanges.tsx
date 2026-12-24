import { useEffect, useId, useRef, useState, type ReactNode } from 'react';

import type { ChangeHistory, ChangePreview, ChangeSummary } from '@/types/changes';
import type { ListedBox, OlderAgent, T3Versions } from '@/types/lists';
import BoxIcon, { iconButton } from './BoxIcon';
import { EndingThreads, HistoryList, PreviewList } from './ChangeLists';
import When from './When';

/** The T3 a relaunch leaves installed beside the one that runs (#552). */
export interface Restart {
    from: string;
    to: string;
    /** The agent CLIs T3 keeps from its start, which the restart moves to the installed ones. */
    agents: OlderAgent[];
}

/** A button that relaunches the Box once the person confirms in the dialog (#548). `post` adds `update_t3` only for `true`. */
export interface Confirm {
    label: 'Update / relaunch box' | 'Start Box';
    post: (restartT3: boolean) => void;
    /** Set when the relaunch would leave an older T3 running: the dialog offers the restart, never chosen for the person. */
    restart: Restart | null;
}

/** The restart a relaunch would offer: T3 has an update, or an earlier relaunch installed one that does not run yet. */
export function restartOf(versions: T3Versions | null): Restart | null {
    if (!versions?.running) return null;
    const agents = versions.agents ?? [];
    const to =
        versions.update ??
        (versions.installed !== versions.running ? versions.installed : null) ??
        (agents.length > 0 ? versions.running : null);
    return to ? { from: versions.running, to, agents } : null;
}

/** `Codex 0.174.0 → 0.180.0, Claude Code 2.1.1 → 2.1.3`. */
export function agentMoves(agents: OlderAgent[]): string {
    return agents.map(({ name, running, installed }) => `${name} ${running} → ${installed}`).join(', ');
}

type Load<T> = { state: 'loading' } | { state: 'failed'; why: string } | { state: 'done'; value: T };

function record(value: unknown): value is Record<string, unknown> {
    return typeof value === 'object' && value !== null;
}

function readPreview(value: unknown): ChangePreview | null {
    return record(value) &&
        typeof value.summary === 'string' &&
        Array.isArray(value.entries) &&
        record(value.known) &&
        record(value.t3) &&
        Array.isArray(value.working) &&
        record(value.upstream)
        ? (value as unknown as ChangePreview)
        : null;
}

function readHistory(value: unknown): ChangeHistory | null {
    return record(value) && Array.isArray(value.launches) ? (value as unknown as ChangeHistory) : null;
}

/** One JSON answer of the Kitchen about the Box, asked once when `path` is set and again on `retry`. */
function useAnswer<T>(path: string | null, read: (value: unknown) => T | null) {
    const [load, setLoad] = useState<Load<T>>({ state: 'loading' });
    const [attempt, setAttempt] = useState(0);
    useEffect(() => {
        if (!path) return;
        const controller = new AbortController();
        setLoad({ state: 'loading' });
        void (async () => {
            let next: Load<T>;
            try {
                const response = await fetch(path, {
                    signal: controller.signal,
                    cache: 'no-store',
                    credentials: 'same-origin',
                    headers: { Accept: 'application/json' },
                });
                const value = response.ok ? read(await response.json()) : null;
                next = value
                    ? { state: 'done', value }
                    : {
                          state: 'failed',
                          why: response.ok
                              ? 'The Kitchen answered something this page does not read.'
                              : response.status === 404
                                ? 'The Kitchen does not show this for the Box.'
                                : `The Kitchen did not answer (${response.status}).`,
                      };
            } catch {
                next = { state: 'failed', why: 'The Kitchen could not be reached.' };
            }
            if (!controller.signal.aborted) setLoad(next);
        })();
        return () => controller.abort();
    }, [path, attempt]);
    return { load, retry: () => setAttempt((n) => n + 1) };
}

function Loading<T>({
    load,
    retry,
    children,
}: {
    load: Load<T>;
    retry: () => void;
    children: (value: T) => ReactNode;
}) {
    if (load.state === 'loading') return <p role="status">Reading…</p>;
    if (load.state === 'failed')
        return (
            <div role="alert" className="space-y-2">
                <p className="m-0 text-bad">{load.why}</p>
                <button type="button" className="px-3 py-1.5" onClick={retry}>
                    Try again
                </button>
            </div>
        );
    return <>{children(load.value)}</>;
}

/** The card's line: what a relaunch brings, as a button that opens the dialog. */
export function ChangesLine({ changes, open }: { changes: ChangeSummary; open: () => void }) {
    const { known } = changes;
    return (
        <button
            type="button"
            aria-haspopup="dialog"
            onClick={open}
            title={known.state === 'current' ? 'What a relaunch changes' : known.why}
            className={`block w-full border-none bg-transparent p-0 text-left text-xs wrap-anywhere hover:underline focus-visible:outline-2 focus-visible:outline-accent ${changes.count > 0 ? 'font-semibold text-accent' : 'font-normal text-muted'}`}
        >
            {changes.summary}
            {known.state === 'last_known' && (
                <span className="font-normal text-muted italic">
                    {' '}
                    as of <When at={known.observed_at} />
                </span>
            )}
        </button>
    );
}

type Tab = 'preview' | 'history';

interface Props {
    box: ListedBox;
    /** Set when a relaunch button opened the dialog: it then asks before it posts. */
    confirm: Confirm | null;
    /** A job runs on the Box: the relaunch waits for it. */
    busy: boolean;
    close: () => void;
}

/** What a relaunch changes on the Box and its launch history (#548); with `confirm`, the question before a relaunch. */
export default function BoxChanges({ box, confirm, busy, close }: Props) {
    const dialog = useRef<HTMLDialogElement>(null);
    const id = useId();
    const [tab, setTab] = useState<Tab>('preview');
    const [seen, setSeen] = useState<Record<Tab, boolean>>({ preview: true, history: false });
    const [restart, setRestart] = useState(false);
    const base = `/boxes/${encodeURIComponent(box.machine)}`;
    const preview = useAnswer(`${base}/changes`, readPreview);
    const history = useAnswer(seen.history ? `${base}/history` : null, readHistory);

    useEffect(() => {
        const element = dialog.current;
        element?.showModal();
        return () => element?.close();
    }, []);

    function show(next: Tab) {
        setTab(next);
        setSeen((was) => ({ ...was, [next]: true }));
    }

    const tabs: { key: Tab; label: string }[] = [
        { key: 'preview', label: 'What a relaunch changes' },
        { key: 'history', label: 'History' },
    ];
    const title = confirm ? `${confirm.label}?` : 'What a relaunch changes';
    const loaded = preview.load.state === 'done' ? preview.load.value : null;

    return (
        <dialog
            ref={dialog}
            aria-labelledby={`${id}-title`}
            onCancel={close}
            onClick={(event) => {
                if (event.target === event.currentTarget) close();
            }}
            className="fixed inset-y-0 right-0 left-auto m-0 h-dvh max-h-none w-full max-w-xl bg-card text-sm text-fg shadow-2xl backdrop:bg-black/40"
        >
            <div className="flex min-h-full flex-col">
                <header className="sticky top-0 z-10 border-b border-border bg-card px-4 pt-4 sm:px-6 sm:pt-5">
                    <div className="flex items-center justify-between gap-4">
                        <div className="min-w-0">
                            <h2 className="m-0 text-xl" id={`${id}-title`}>
                                {title}
                            </h2>
                            <div className="font-mono text-muted wrap-anywhere">
                                <span className="mr-2 text-accent">{box.id}</span>
                                {box.machine}
                            </div>
                        </div>
                        <button type="button" aria-label="Close" title="Close" className={iconButton} onClick={close}>
                            <BoxIcon name="x" />
                        </button>
                    </div>
                    <div role="tablist" aria-label="Relaunch" className="mt-3 flex gap-1">
                        {tabs.map(({ key, label }) => (
                            <button
                                key={key}
                                type="button"
                                role="tab"
                                id={`${id}-tab-${key}`}
                                aria-selected={tab === key}
                                aria-controls={`${id}-panel-${key}`}
                                onClick={() => show(key)}
                                className={`-mb-px rounded-none border-0 border-b-2 bg-transparent px-2 py-2 text-xs sm:text-sm ${tab === key ? 'border-accent text-accent' : 'border-transparent text-muted'}`}
                            >
                                {label}
                            </button>
                        ))}
                    </div>
                </header>
                <div className="flex-1 space-y-4 p-4 sm:p-6">
                    {confirm?.label === 'Start Box' && (
                        <p className="m-0 text-muted">The Box is stopped. Starting it launches it again.</p>
                    )}
                    {confirm?.restart && (
                        <div className="space-y-2 rounded-lg border border-warn/40 bg-warn/5 p-3 text-xs">
                            <label className="flex cursor-pointer items-start gap-2 text-sm font-semibold">
                                <input
                                    type="checkbox"
                                    checked={restart}
                                    onChange={(event) => setRestart(event.target.checked)}
                                    aria-describedby={`${id}-restart`}
                                    className="mt-1 focus-visible:outline-2 focus-visible:outline-accent"
                                />
                                <span>
                                    Restart T3 now:{' '}
                                    <span className="font-mono tabular-nums wrap-anywhere">
                                        {confirm.restart.from === confirm.restart.to
                                            ? agentMoves(confirm.restart.agents)
                                            : `${confirm.restart.from} → ${confirm.restart.to}`}
                                    </span>
                                </span>
                            </label>
                            <div id={`${id}-restart`} className="space-y-2">
                                <p className="m-0">
                                    <strong>
                                        A restart ends every agent session that runs on the Box. Threads and files stay.
                                    </strong>{' '}
                                    {confirm.restart.from === confirm.restart.to
                                        ? `T3 ${confirm.restart.from} started with these versions and keeps them for every new session; without the restart they stay, and the newer ones' models are not in T3's picker.`
                                        : `Without it, the relaunch installs T3 ${confirm.restart.to} and T3 ${confirm.restart.from} keeps running with its sessions.`}
                                    {confirm.restart.from !== confirm.restart.to &&
                                        confirm.restart.agents.length > 0 &&
                                        ` The restart also moves ${agentMoves(confirm.restart.agents)}.`}
                                </p>
                                <EndingThreads preview={loaded} reading={preview.load.state === 'loading'} />
                            </div>
                        </div>
                    )}
                    <div
                        role="tabpanel"
                        id={`${id}-panel-preview`}
                        aria-labelledby={`${id}-tab-preview`}
                        hidden={tab !== 'preview'}
                    >
                        <Loading load={preview.load} retry={preview.retry}>
                            {(value) => <PreviewList preview={value} />}
                        </Loading>
                    </div>
                    {seen.history && (
                        <div
                            role="tabpanel"
                            id={`${id}-panel-history`}
                            aria-labelledby={`${id}-tab-history`}
                            hidden={tab !== 'history'}
                        >
                            <Loading load={history.load} retry={history.retry}>
                                {(value) => <HistoryList history={value} />}
                            </Loading>
                        </div>
                    )}
                </div>
                {confirm && (
                    <footer className="sticky bottom-0 flex flex-wrap justify-end gap-2 border-t border-border bg-card px-4 py-3 sm:px-6">
                        <button type="button" onClick={close}>
                            Cancel
                        </button>
                        <button
                            type="button"
                            className="primary disabled:cursor-not-allowed disabled:opacity-40"
                            disabled={busy}
                            onClick={() => {
                                confirm.post(!!confirm.restart && restart);
                                close();
                            }}
                        >
                            {confirm.restart && restart ? `${confirm.label} and restart T3` : confirm.label}
                        </button>
                    </footer>
                )}
            </div>
        </dialog>
    );
}
