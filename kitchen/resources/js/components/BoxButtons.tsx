import { router } from '@inertiajs/react';

import type { ListPage } from '@/types/boxes';
import type { ListedBox, T3Versions } from '@/types/lists';
import { restartOf, type Confirm } from './BoxChanges';
import type { VisitOptions } from './useCardAction';
import BoxIcon, { iconButton } from './BoxIcon';
import ConnectLinks from './ConnectLinks';
import SessionsLink from './SessionsLink';
import TerminalLink from './TerminalLink';

interface Props {
    box: ListedBox;
    busy: boolean;
    unused: boolean;
    waiting: boolean;
    open: () => void;
    /** The list the buttons are on; a launch, stop or delete returns there (#413). */
    from: ListPage;
    /** Opens the relaunch dialog, which posts only when the person confirms (#548). */
    ask: (confirm: Confirm) => void;
    /** Sends a stop, relaunch or delete so the card follows it (`useCardAction`). */
    act: (visit: (options: VisitOptions) => void) => void;
}

/** Relaunches the Box with what its buttons always posted, and `update_t3` only when the person chose the restart. */
function relaunch(box: ListedBox, from: ListPage, restartT3: boolean, options: VisitOptions) {
    const data = { return: from, machine: box.machine, ...(restartT3 ? { update_t3: true } : {}) };
    router.post(box.target.path, data, options);
}

/** The one Update / relaunch box button of a running Box of the person's own, near the top of its card (#564). */
export function RelaunchButton({
    box,
    t3,
    busy,
    from,
    ask,
    act,
}: Pick<Props, 'box' | 'busy' | 'from' | 'ask' | 'act'> & {
    /** The Box's T3 versions, which decide whether the relaunch dialog offers a T3 restart (#552). */
    t3: T3Versions | null;
}) {
    if (!box.mine || box.state !== 'running' || box.target.link) return null;
    return (
        <button
            type="button"
            aria-haspopup="dialog"
            title="What a relaunch changes, then relaunch"
            className="rounded-md border border-accent bg-card px-2 py-1 text-xs font-semibold text-accent hover:bg-accent/10 focus-visible:outline-2 focus-visible:outline-accent disabled:cursor-not-allowed disabled:opacity-40"
            disabled={busy}
            onClick={() =>
                ask({
                    label: 'Update / relaunch box',
                    post: (restartT3) => act((options) => relaunch(box, from, restartT3, options)),
                    restart: restartOf(t3),
                })
            }
        >
            Update / relaunch box
        </button>
    );
}

export default function BoxButtons({ box, busy, unused, waiting, open, from, ask, act }: Props) {
    const running = box.state === 'running';
    const path = `/boxes/${box.machine}`;
    const back = { return: from };

    const launch = (restartT3: boolean) => act((options) => relaunch(box, from, restartT3, options));

    return (
        <div className="flex flex-wrap items-center gap-1">
            {box.reach &&
                (running ? (
                    <TerminalLink machine={box.machine} />
                ) : (
                    <button disabled title="Terminal" aria-label="Terminal" className={iconButton}>
                        <BoxIcon name="term" />
                    </button>
                ))}
            <ConnectLinks box={box} />
            {running ? (
                <SessionsLink machine={box.machine} />
            ) : (
                <button disabled title="Agent sessions" aria-label="Agent sessions" className={iconButton}>
                    <BoxIcon name="sess" />
                </button>
            )}
            {box.reach && (
                <button
                    title="T3 links"
                    aria-label="T3 links"
                    aria-haspopup="dialog"
                    disabled={!running || busy}
                    onClick={open}
                    className={`${iconButton} ${unused ? 'border-accent! bg-accent/10! text-accent!' : ''}`}
                >
                    <BoxIcon name="link" />
                    {waiting && (
                        <span className="absolute -top-1 -right-1 size-2.5 rounded-full bg-orange-500 ring-2 ring-card" />
                    )}
                </button>
            )}
            {box.reach &&
                (running && !busy ? (
                    // A plain link: the Kitchen answers with a redirect to the Box's T3, already paired (#424).
                    <a
                        href={`${path}/t3/open`}
                        target="_blank"
                        rel="noopener noreferrer"
                        title="Open in T3"
                        aria-label="Open in T3"
                        className={iconButton}
                    >
                        <BoxIcon name="open" />
                    </a>
                ) : (
                    <button disabled title="Open in T3" aria-label="Open in T3" className={iconButton}>
                        <BoxIcon name="open" />
                    </button>
                ))}
            {box.mine && (
                <>
                    <span className="mx-1 h-5 border-l border-border" />
                    {running && (
                        <button
                            title="Stop Box"
                            aria-label="Stop Box"
                            className={iconButton}
                            disabled={busy}
                            onClick={() => act((options) => router.post(`${path}/stop`, back, options))}
                        >
                            <BoxIcon name="stop" />
                        </button>
                    )}
                    {!running && !box.target.link && (
                        <button
                            title="Start Box (launch again)"
                            aria-label="Start Box"
                            aria-haspopup="dialog"
                            className={iconButton}
                            disabled={busy}
                            onClick={() => ask({ label: 'Start Box', post: launch, restart: null })}
                        >
                            <BoxIcon name="start" />
                        </button>
                    )}
                    <button
                        title="Delete Box"
                        aria-label="Delete Box"
                        className={`${iconButton} hover:text-bad! hover:border-bad!`}
                        disabled={busy}
                        onClick={() => {
                            if (
                                window.confirm(
                                    `Delete ${box.machine}? Its agent sessions are archived first. Commits that are not pushed are lost.`,
                                )
                            ) {
                                act((options) => router.delete(path, { ...options, data: back }));
                            }
                        }}
                    >
                        <BoxIcon name="del" />
                    </button>
                </>
            )}
        </div>
    );
}
