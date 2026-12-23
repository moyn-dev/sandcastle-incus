import { router } from '@inertiajs/react';

import type { ListPage } from '@/types/boxes';
import type { ListedBox, T3Versions } from '@/types/lists';

interface Props {
    box: ListedBox;
    versions: T3Versions;
    working: number;
    busy: boolean;
    /** The list the card is on; the update returns there (#413). */
    from: ListPage;
}

/** The T3 a Box runs, the installed one when it is another, and the launcher's button to update. */
export default function T3Version({ box, versions, working, busy, from }: Props) {
    const { running, installed, update } = versions;
    if (!running) return null;

    function start() {
        const active = working ? ` ${working} thread${working === 1 ? ' is' : 's are'} working now.` : '';
        const question =
            `Update T3 on ${box.machine} from ${running} to ${update}?${active}\n\n` +
            'This launches the Box again, which also updates its other tools, and restarts T3. ' +
            'The restart ends every agent session that runs on the Box. Threads and files stay.';
        if (window.confirm(question)) {
            router.post(
                box.target.path,
                { return: from, update_t3: true, machine: box.machine },
                { preserveScroll: true },
            );
        }
    }

    return (
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted">
            <span className="tabular-nums">
                T3 {running} running
                {installed && installed !== running && ` · ${installed} installed`}
                {update && update !== installed && ` · ${update} available`}
            </span>
            {update && box.mine && (
                <button
                    type="button"
                    disabled={busy}
                    onClick={start}
                    className="rounded-md border border-accent bg-card px-2 py-0.5 text-xs font-semibold text-accent hover:bg-accent/10 focus-visible:outline-2 focus-visible:outline-accent disabled:cursor-not-allowed disabled:opacity-40"
                >
                    Update T3
                </button>
            )}
        </div>
    );
}
