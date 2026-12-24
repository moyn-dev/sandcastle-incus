import { Link, usePage } from '@inertiajs/react';
import { useState, type ReactNode } from 'react';

import { RelaunchButton } from '@/components/BoxButtons';
import BoxChanges, { type Confirm } from '@/components/BoxChanges';
import {
    boxSummary,
    cellsOf,
    cellWords,
    countsLabel,
    outdatedOn,
    prominent,
    type ToolCell,
    waitingGroups,
} from '@/components/toolsView';
import { returnTo } from '@/components/LaunchField';
import useCardAction from '@/components/useCardAction';
import When from '@/components/When';
import usePollWhile from '@/hooks/usePollWhile';
import AppLayout from '@/layouts/AppLayout';
import type {
    BoxImage,
    BoxTools,
    Cell,
    FailedUpdate,
    ImageBuild,
    ImageHistory as History,
    LookupState,
    ToolRow,
    ToolsOverview,
    WaitingModel,
} from '@/types/tools';

/** T3's mise name (`sources::T3_MISE`). */
const T3_KEY = 'npm:t3';

const SCOPES = [
    { scope: 'mine', href: '/tools', label: 'My Boxes' },
    { scope: 'others', href: '/tools?boxes=others', label: 'Others’ too' },
] as const;

function Muted({ children }: { children: ReactNode }) {
    return <span className="text-muted">{children}</span>;
}

function Section({ title, children, id }: { title: string; children: ReactNode; id?: string }) {
    return (
        <section id={id} aria-label={title} className="mt-8 scroll-mt-4">
            <h2 className="mb-3 text-lg font-semibold">{title}</h2>
            {children}
        </section>
    );
}

function ScopeToggle({ scope }: { scope: ToolsOverview['scope'] }) {
    return (
        <nav aria-label="Boxes shown" className="inline-flex rounded-lg border border-border p-0.5 text-sm">
            {SCOPES.map((entry) => (
                <Link
                    key={entry.scope}
                    href={entry.href}
                    aria-current={entry.scope === scope ? 'page' : undefined}
                    className={`rounded-md px-3 py-1 whitespace-nowrap no-underline ${
                        entry.scope === scope ? 'bg-code font-semibold text-fg' : 'text-muted hover:text-fg'
                    }`}
                >
                    {entry.label}
                </Link>
            ))}
        </nav>
    );
}

function ImageLine({ image }: { image: BoxImage }) {
    return (
        <p className="m-0 text-sm wrap-anywhere">
            Box image <code className="rounded bg-code px-1.5 py-0.5">{image.alias}</code>
            {image.build && (
                <>
                    {' '}
                    · build <code className="rounded bg-code px-1.5 py-0.5">{image.build}</code>
                </>
            )}
            {image.built_at && (
                <>
                    {' '}
                    · built <When at={image.built_at} />
                </>
            )}
            {image.tools === null && (
                <>
                    {' '}
                    · <Muted>versions not recorded for this build</Muted>
                </>
            )}
            {image.read_at && (
                <Muted>
                    {' '}
                    · read <When at={image.read_at} />
                </Muted>
            )}
            {image.error && (
                <span className="block text-bad">
                    Reading the Box image failed
                    {image.failed_at && (
                        <>
                            {' '}
                            <When at={image.failed_at} />
                        </>
                    )}
                    : {image.error}
                </span>
            )}
        </p>
    );
}

function Failures({ failures }: { failures: LookupState[] }) {
    if (failures.length === 0) return null;
    return (
        <div role="alert" className="mt-4 rounded-lg border border-bad/40 bg-bad/5 px-4 py-3 text-sm">
            <p className="m-0 font-semibold text-bad">
                {failures.length === 1 ? 'A lookup failed' : `${failures.length} lookups failed`}; the newest versions
                may be out of date.
            </p>
            <ul className="mt-1.5 mb-0 space-y-1 pl-5">
                {failures.map((failure) => (
                    <li key={failure.source} className="wrap-anywhere">
                        <b>{failure.source}</b>: {failure.error ?? 'did not answer'}{' '}
                        <Muted>
                            ·{' '}
                            {failure.answered_at ? (
                                <>
                                    last answer <When at={failure.answered_at} />
                                </>
                            ) : (
                                'no answer recorded'
                            )}
                            {failure.checked_at && (
                                <>
                                    {' '}
                                    · asked <When at={failure.checked_at} />
                                </>
                            )}
                        </Muted>
                    </li>
                ))}
            </ul>
        </div>
    );
}

function Newest({ tool }: { tool: ToolRow }) {
    const { newest } = tool;
    if (!newest.version) return <Muted>{newest.unknown_why ?? 'not known'}</Muted>;
    return (
        <span className="wrap-anywhere">
            {newest.url ? (
                <a href={newest.url} target="_blank" rel="noopener noreferrer" className="font-mono font-semibold">
                    {newest.version}
                </a>
            ) : (
                <span className="font-mono font-semibold">{newest.version}</span>
            )}
            {newest.date && (
                <span className="ml-1.5 text-xs text-muted">
                    {newest.date_kind === 'found' ? 'found ' : ''}
                    <When at={newest.date} />
                </span>
            )}
        </span>
    );
}

function Lookup({ lookup }: { lookup: LookupState | null }) {
    if (!lookup) return <Muted>not looked up</Muted>;
    if (lookup.error)
        return (
            <span className="text-bad wrap-anywhere">
                lookup failed
                {lookup.checked_at && (
                    <>
                        {' '}
                        <When at={lookup.checked_at} />
                    </>
                )}
                : {lookup.error}
            </span>
        );
    if (lookup.answered_at)
        return (
            <Muted>
                answer <When at={lookup.answered_at} />
            </Muted>
        );
    return <Muted>no answer recorded</Muted>;
}

function ImageVersion({ tool }: { tool: ToolRow }) {
    return tool.image.version ? (
        <span className="font-mono">{tool.image.version}</span>
    ) : (
        <Muted>{tool.image.note ?? 'not recorded'}</Muted>
    );
}

function Counts({ tool, pick }: { tool: ToolRow; pick: (key: string) => void }) {
    const { text, outdated } = countsLabel(tool.counts);
    if (!outdated) return <span className={tool.counts.up_to_date > 0 ? 'text-ok' : 'text-muted'}>{text}</span>;
    return (
        <button
            type="button"
            className="px-2 py-0.5 text-sm font-semibold text-warn"
            title={`Show the Boxes that a relaunch or a T3 restart would move on ${tool.label}`}
            onClick={() => pick(tool.key)}
        >
            {text}
        </button>
    );
}

function ToolsTable({ tools, pick }: { tools: ToolRow[]; pick: (key: string) => void }) {
    const groups = [
        { kind: 'tool', title: 'Tools', rows: tools.filter((tool) => tool.kind === 'tool') },
        { kind: 'pack', title: 'Skill packs', rows: tools.filter((tool) => tool.kind === 'pack') },
    ].filter((group) => group.rows.length > 0);

    return (
        <>
            <table className="hidden w-full text-sm md:table">
                <thead>
                    <tr className="text-left text-xs text-muted">
                        <th className="py-1.5 pr-4 font-medium">Tool</th>
                        <th className="py-1.5 pr-4 font-medium">Newest</th>
                        <th className="py-1.5 pr-4 font-medium">Lookup</th>
                        <th className="py-1.5 pr-4 font-medium">Box image</th>
                        <th className="py-1.5 font-medium">Boxes</th>
                    </tr>
                </thead>
                {groups.map((group) => (
                    <tbody key={group.kind}>
                        {groups.length > 1 && (
                            <tr>
                                <th
                                    colSpan={5}
                                    className="pt-4 pb-1 text-left text-xs font-semibold text-muted uppercase"
                                >
                                    {group.title}
                                </th>
                            </tr>
                        )}
                        {group.rows.map((tool) => (
                            <tr key={tool.key} className="border-t border-border align-top">
                                <td className="py-2 pr-4 font-semibold">
                                    {tool.label}
                                    {tool.spec && (
                                        <span className="ml-1.5 text-xs font-normal text-muted">{tool.spec}</span>
                                    )}
                                </td>
                                <td className="py-2 pr-4">
                                    <Newest tool={tool} />
                                </td>
                                <td className="py-2 pr-4 text-xs">
                                    <Lookup lookup={tool.lookup} />
                                </td>
                                <td className="py-2 pr-4">
                                    <ImageVersion tool={tool} />
                                </td>
                                <td className="py-2">
                                    <Counts tool={tool} pick={pick} />
                                </td>
                            </tr>
                        ))}
                    </tbody>
                ))}
            </table>
            <div className="space-y-4 md:hidden">
                {groups.map((group) => (
                    <div key={group.kind}>
                        {groups.length > 1 && (
                            <h3 className="mb-1.5 text-xs font-semibold text-muted uppercase">{group.title}</h3>
                        )}
                        <ul className="m-0 list-none space-y-2 p-0">
                            {group.rows.map((tool) => (
                                <li key={tool.key} className="space-y-1 rounded-lg border border-border p-3 text-sm">
                                    <div className="flex flex-wrap items-baseline justify-between gap-2">
                                        <b>{tool.label}</b>
                                        <Counts tool={tool} pick={pick} />
                                    </div>
                                    <div>
                                        <Muted>Newest </Muted>
                                        <Newest tool={tool} />
                                    </div>
                                    <div className="text-xs">
                                        <Lookup lookup={tool.lookup} />
                                    </div>
                                    <div>
                                        <Muted>Box image </Muted>
                                        <ImageVersion tool={tool} />
                                    </div>
                                </li>
                            ))}
                        </ul>
                    </div>
                ))}
            </div>
        </>
    );
}

function Waiting({ waiting }: { waiting: WaitingModel[] }) {
    if (waiting.length === 0) return null;
    return (
        <Section title="Models waiting for an update">
            <ul className="m-0 list-none space-y-1.5 p-0 text-sm">
                {waitingGroups(waiting).map((group) => (
                    <li key={group.key} className="rounded-lg border border-border px-3 py-2 wrap-anywhere">
                        <b>{group.model}</b> needs <code>{group.provider}</code> {group.needs}
                        <Muted>
                            {' '}
                            · {group.boxes.length} Box{group.boxes.length === 1 ? '' : 'es'}
                        </Muted>
                        <ul className="mt-1 mb-0 list-none space-y-0.5 p-0 text-xs">
                            {group.boxes.map((model) => (
                                <li key={model.box_id}>
                                    <span className="font-mono">
                                        <span className="text-accent">{model.box_id}</span> {model.machine}
                                    </span>{' '}
                                    has {model.has ?? 'none'}
                                    {model.installed_suffices && (
                                        <span className="text-warn"> · {model.installed} installed · restart T3</span>
                                    )}
                                    {model.checked_at && (
                                        <Muted>
                                            {' '}
                                            · T3 checked <When at={model.checked_at} />
                                        </Muted>
                                    )}
                                </li>
                            ))}
                        </ul>
                    </li>
                ))}
            </ul>
        </Section>
    );
}

function FailedUpdates({ failed }: { failed: FailedUpdate[] }) {
    if (failed.length === 0) return null;
    return (
        <Section title="Failed updates">
            <ul className="m-0 list-none space-y-1.5 p-0 text-sm">
                {failed.map((update) => (
                    <li
                        key={`${update.job}:${update.tool}`}
                        className="rounded-lg border border-bad/40 px-3 py-2 wrap-anywhere"
                    >
                        <span className="font-mono">
                            <span className="text-accent">{update.box_id}</span> {update.machine}
                        </span>
                        : <b>{update.label}</b> {update.keeps ? `stayed at ${update.keeps}` : 'not installed'}
                        {update.wanted && `, ${update.wanted} did not arrive`}
                        <span className="block text-xs text-muted">
                            {update.why} ·{' '}
                            <Link href={`/jobs/${update.job}`} className="text-accent">
                                launch <When at={update.ended_at} />
                            </Link>
                        </span>
                    </li>
                ))}
            </ul>
        </Section>
    );
}

function Moves({ build }: { build: ImageBuild }) {
    if (!build.recorded) return <Muted>versions not recorded for this build</Muted>;
    if (!build.since) return <Muted>the build before has no versions recorded</Muted>;
    if (build.moves.length === 0) return <Muted>no tool moved</Muted>;
    return (
        <ul className="m-0 list-none space-y-1 p-0">
            {build.moves.map((move) => (
                <li key={move.key}>
                    <b>{move.label}</b>{' '}
                    <span className="font-mono">
                        {move.from ?? 'none'} → {move.to ?? 'removed'}
                    </span>
                    {move.releases.length > 0 && (
                        <details className="text-xs">
                            <summary className="cursor-pointer text-muted">
                                {move.releases_total} release{move.releases_total === 1 ? '' : 's'}
                                {move.releases_total > move.releases.length &&
                                    `, the newest ${move.releases.length} shown`}
                            </summary>
                            {move.releases.map((release) => (
                                <div key={release.version} className="mt-1.5">
                                    <a href={release.url} className="font-mono text-accent" rel="noreferrer">
                                        {release.version}
                                    </a>
                                    {release.published_at && (
                                        <span className="text-muted">
                                            {' '}
                                            · <When at={release.published_at} />
                                        </span>
                                    )}
                                    {release.notes && (
                                        <pre className="mt-1 max-h-48 overflow-auto whitespace-pre-wrap rounded bg-code p-2">
                                            {release.notes}
                                        </pre>
                                    )}
                                </div>
                            ))}
                        </details>
                    )}
                </li>
            ))}
        </ul>
    );
}

function Builds({ builds }: { builds: ImageBuild[] }) {
    return (
        <ul className="m-0 list-none space-y-1.5 p-0 text-sm">
            {builds.map((build) => (
                <li key={build.fingerprint} className="rounded-lg border border-border px-3 py-2 wrap-anywhere">
                    <code className="rounded bg-code px-1.5 py-0.5">{build.alias}</code>{' '}
                    <span className="text-muted">
                        built <When at={build.built_at} />
                    </span>
                    {build.in_use && <span className="ml-1.5 text-ok">· new Boxes start from it</span>}
                    {build.gone_at && (
                        <span className="ml-1.5 text-muted">
                            · removed <When at={build.gone_at} />
                        </span>
                    )}
                    <div className="mt-1">
                        <Moves build={build} />
                    </div>
                </li>
            ))}
        </ul>
    );
}

function ImageHistory({ history }: { history: History }) {
    if (history.box_image.length === 0 && history.repositories.length === 0) return null;
    return (
        <Section title="Image history" id="image-history">
            {history.box_image.length > 0 && (
                <>
                    <h3 className="mt-0 mb-1.5 text-sm font-medium">Box image</h3>
                    <Builds builds={history.box_image} />
                </>
            )}
            {history.repositories.map((repository) => (
                <div key={repository.repository} className="mt-3">
                    <h3 className="mt-0 mb-1.5 text-sm font-medium">
                        Repository image of <span className="font-mono">{repository.repository}</span>
                    </h3>
                    <Builds builds={repository.builds} />
                </div>
            ))}
        </Section>
    );
}

const TONE: Record<ToolCell['cell']['status'], string> = {
    behind: 'border-warn/60 bg-warn/10 text-warn',
    restart_t3: 'border-accent/60 bg-accent/10 text-accent',
    not_installed: 'border-warn/60 bg-warn/10 text-warn',
    off: 'border-border text-muted',
    unknown: 'border-border bg-code text-muted',
    up_to_date: 'border-ok/40 text-ok',
    absent: 'border-border text-muted',
};

function CellChip({ tool, cell }: ToolCell) {
    const { word, note } = cellWords(cell);
    return (
        <li className={`rounded-md border px-2 py-1 text-xs wrap-anywhere ${TONE[cell.status]}`}>
            <span className="font-semibold text-fg">{tool.label}</span>{' '}
            {cell.version && <span className="font-mono">{cell.version}</span>} <span>{word}</span>
            {note && <span className="block font-semibold">{note}</span>}
        </li>
    );
}

function Knowledge({ known }: { known: BoxTools['known'] }) {
    switch (known.state) {
        case 'current':
            return null;
        case 'last_known':
            return (
                <span className="text-xs text-warn">
                    last known <When at={known.observed_at} /> — {known.why}
                </span>
            );
        case 'unknown':
            return <span className="text-xs text-warn">unknown — {known.why}</span>;
    }
}

/** T3's versions as its cell compares them: `runs` is set only when the running T3 is older than the installed one. */
function T3Line({ t3, cell }: { t3: BoxTools['t3']; cell: Cell | undefined }) {
    const installed = cell?.version ?? t3?.installed ?? null;
    const runs = cell?.runs ?? null;
    if (runs && installed)
        return (
            <span className="text-xs font-semibold text-accent">
                T3 {installed} installed, T3 still uses {runs} · restart T3
            </span>
        );
    const shown = t3?.running ?? installed;
    return shown ? <span className="text-xs text-muted">T3 {shown}</span> : null;
}

/** The Dashboard's relaunch button and sheet for one Box. A relaunch from here comes back to this page. */
function Relaunch({ box }: { box: BoxTools }) {
    const from = returnTo(usePage().url);
    const [confirm, setConfirm] = useState<Confirm | null>(null);
    const action = useCardAction(box.machine);
    const busy = action.busy || box.job?.state === 'queued' || box.job?.state === 'running';
    return (
        <>
            <RelaunchButton box={box} t3={box.t3} busy={busy} from={from} ask={setConfirm} act={action.act} />
            {action.pending?.phase === 'failed' && (
                <span role="alert" className="text-xs text-bad">
                    {action.pending.message}
                </span>
            )}
            {confirm && <BoxChanges box={box} confirm={confirm} busy={busy} close={() => setConfirm(null)} />}
        </>
    );
}

function BoxCard({ box, tools }: { box: BoxTools; tools: ToolRow[] }) {
    const cells = cellsOf(box, tools);
    const shown = prominent(cells);
    const summary = boxSummary(box);
    return (
        <li className="space-y-2 rounded-xl border border-border bg-card p-3 text-sm">
            <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="min-w-0 space-y-0.5 wrap-anywhere">
                    <div className="font-mono font-semibold">
                        <span className="mr-2 text-accent">{box.id}</span>
                        {box.machine}
                    </div>
                    <div className="text-xs text-muted">
                        {box.repository}
                        {!box.mine && box.launcher && ` · by ${box.launcher}`}
                    </div>
                    <div className="flex flex-wrap gap-x-3">
                        <Knowledge known={box.known} />
                        <T3Line t3={box.t3} cell={box.cells.find((cell) => cell.key === T3_KEY)} />
                    </div>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                    <span className={summary ? 'font-semibold text-warn' : 'text-ok'}>
                        {summary ?? (shown.length === 0 && box.known.state !== 'unknown' ? 'up to date' : '')}
                    </span>
                    {box.can_reach && <Relaunch box={box} />}
                </div>
            </div>
            {shown.length > 0 && (
                <ul className="m-0 grid list-none grid-cols-[repeat(auto-fill,minmax(min(100%,11rem),1fr))] gap-1.5 p-0">
                    {shown.map((entry) => (
                        <CellChip key={entry.tool.key} {...entry} />
                    ))}
                </ul>
            )}
            {cells.length > shown.length && (
                <details>
                    <summary className="cursor-pointer text-xs text-muted">All {cells.length} tools and packs</summary>
                    <ul className="m-0 mt-1.5 grid list-none grid-cols-[repeat(auto-fill,minmax(min(100%,11rem),1fr))] gap-1.5 p-0">
                        {cells.map((entry) => (
                            <CellChip key={entry.tool.key} {...entry} />
                        ))}
                    </ul>
                </details>
            )}
        </li>
    );
}

function Boxes({
    boxes,
    tools,
    filter,
    clear,
}: {
    boxes: BoxTools[];
    tools: ToolRow[];
    filter: string | null;
    clear: () => void;
}) {
    const tool = filter ? tools.find((entry) => entry.key === filter) : undefined;
    const shown = filter ? outdatedOn(boxes, filter) : boxes;
    return (
        <Section title="Boxes" id="boxes">
            {tool && (
                <p className="mb-3 flex flex-wrap items-center gap-2 text-sm">
                    <span>
                        Boxes behind on <b>{tool.label}</b> or waiting for a T3 restart: {shown.length} of{' '}
                        {boxes.length}
                    </span>
                    <button type="button" className="px-2 py-0.5 text-sm" onClick={clear}>
                        Clear filter
                    </button>
                </p>
            )}
            {boxes.length === 0 ? (
                <p className="rounded-xl border border-dashed border-border p-7 text-center text-muted">
                    You have no Boxes; the tools and the Box image are shown.
                </p>
            ) : (
                <ul className="m-0 list-none space-y-2.5 p-0">
                    {shown.map((box) => (
                        <BoxCard key={box.machine} box={box} tools={tools} />
                    ))}
                </ul>
            )}
        </Section>
    );
}

/** The Tools page (#576): each tool's newest release, the Box image's versions and the versions on the Boxes shown. */
export default function ToolsIndex({
    scope,
    tools,
    boxes,
    waiting,
    failed_updates,
    image,
    image_history,
    upstream,
    failures,
    states_as_of,
    sandcastle_error,
    github_error,
}: ToolsOverview) {
    const [filter, setFilter] = useState<string | null>(null);
    // A job started here or elsewhere ends without a stream on this page: reload while one is unfinished.
    usePollWhile(
        boxes.some((box) => box.job?.state === 'queued' || box.job?.state === 'running'),
        ['boxes', 'tools', 'waiting', 'failed_updates', 'states_as_of'],
    );
    const pick = (key: string) => {
        setFilter(key);
        document.getElementById('boxes')?.scrollIntoView({ behavior: 'smooth' });
    };

    return (
        <AppLayout wide>
            <div className="mb-3 flex flex-wrap items-center justify-between gap-3">
                <h1 className="mb-0">Tools</h1>
                <ScopeToggle scope={scope} />
            </div>
            <div className="space-y-1 text-sm">
                <ImageLine image={image} />
                {upstream.never_asked ? (
                    <p className="m-0 text-warn">Tools not looked up yet, so the newest versions are not known.</p>
                ) : (
                    upstream.checked_at && (
                        <p className="m-0 text-muted">
                            Releases looked up <When at={upstream.checked_at} />.
                        </p>
                    )
                )}
                {upstream.error && failures.length === 0 && <p className="m-0 text-bad">{upstream.error}</p>}
                {states_as_of && (
                    <p className="m-0 text-muted">
                        Box states as of <When at={states_as_of} />.
                    </p>
                )}
                {sandcastle_error && <p className="m-0 text-bad">{sandcastle_error}</p>}
                {github_error && <p className="m-0 text-bad">{github_error}</p>}
            </div>
            <Failures failures={failures} />
            <Section title="Tools">
                <ToolsTable tools={tools} pick={pick} />
            </Section>
            <Waiting waiting={waiting} />
            <FailedUpdates failed={failed_updates} />
            <ImageHistory history={image_history} />
            <Boxes boxes={boxes} tools={tools} filter={filter} clear={() => setFilter(null)} />
        </AppLayout>
    );
}
