import type { T3Versions } from '@/types/lists';

/** The T3 a Box runs, the installed one when it is another, and the one a relaunch brings. Update / relaunch box applies it (#552). */
export default function T3Version({ versions }: { versions: T3Versions }) {
    const { running, installed, update, agents = [] } = versions;
    if (!running) return null;

    return (
        <div className="text-xs text-muted tabular-nums">
            T3 {running} running
            {installed && installed !== running && ` · ${installed} installed`}
            {update && update !== installed && ` · ${update} available`}
            {agents.map(
                ({ name, running: kept, installed: newer }) => ` · ${name} ${kept} running, ${newer} installed`,
            )}
        </div>
    );
}
