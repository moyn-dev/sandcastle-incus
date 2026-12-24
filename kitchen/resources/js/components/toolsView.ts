/** What the Tools page (#576) derives from `ToolsOverview`, kept pure so `tests/js` can run it. */

import type { BoxTools, Cell, Counts, ToolRow, WaitingModel } from '@/types/tools';

/** A Box's cell beside the tool it is for. */
export interface ToolCell {
    tool: ToolRow;
    cell: Cell;
}

/** The Box's cells with their tools, in the order of `tools`; a cell of a tool the page does not list is left out. */
export function cellsOf(box: BoxTools, tools: ToolRow[]): ToolCell[] {
    const byKey = new Map(box.cells.map((cell) => [cell.key, cell]));
    return tools.flatMap((tool) => {
        const cell = byKey.get(tool.key);
        return cell ? [{ tool, cell }] : [];
    });
}

/** What a relaunch or a T3 restart would move. */
const OUTDATED: Cell['status'][] = ['behind', 'restart_t3', 'not_installed'];

/** The cells worth a look without opening the Box: what would move, and what is not known. */
export function prominent(cells: ToolCell[]): ToolCell[] {
    return cells.filter(({ cell }) => OUTDATED.includes(cell.status) || cell.status === 'unknown');
}

/** The Boxes a click on the tool's count shows: behind on it, or waiting for a T3 restart to use it. */
export function outdatedOn(boxes: BoxTools[], key: string): BoxTools[] {
    return boxes.filter((box) => box.cells.some((cell) => cell.key === key && OUTDATED.includes(cell.status)));
}

/** `2 behind`, `2 behind + 1 last known` or `1 behind, last known`; `null` for none. */
function phrase(word: string, now: number, lastKnown: number): string | null {
    if (now > 0 && lastKnown > 0) return `${now} ${word} + ${lastKnown} last known`;
    if (now > 0) return `${now} ${word}`;
    if (lastKnown > 0) return `${lastKnown} ${word}, last known`;
    return null;
}

/**
 * `2 behind + 1 last known`, `1 restart T3`, `up to date`, `3 unknown`, or `none shown` when no shown
 * Box has the tool. `outdated`: a relaunch or a T3 restart would move a Box.
 */
export function countsLabel(counts: Counts): { text: string; outdated: boolean } {
    const parts = [
        phrase('behind', counts.behind, counts.last_known_behind),
        phrase('restart T3', counts.restart_t3, counts.last_known_restart_t3),
        phrase('not installed', counts.not_installed, counts.last_known_not_installed),
    ].filter((part) => part !== null);
    const outdated = parts.length > 0;
    if (!outdated && counts.up_to_date > 0) parts.push('up to date');
    if (counts.unknown > 0) parts.push(`${counts.unknown} unknown`);
    return { text: parts.length > 0 ? parts.join(' · ') : 'none shown', outdated };
}

/** A Box's own summary: `2 behind · 1 restart T3`; `null` when nothing would move. */
export function boxSummary(box: Pick<BoxTools, 'behind' | 'restart_t3' | 'not_installed'>): string | null {
    const parts = [
        box.behind > 0 ? `${box.behind} behind` : null,
        box.not_installed > 0 ? `${box.not_installed} not installed` : null,
        box.restart_t3 > 0 ? `${box.restart_t3} restart T3` : null,
    ].filter((part) => part !== null);
    return parts.length > 0 ? parts.join(' · ') : null;
}

/** What a chip says after the tool's name and version, and what a T3 restart would change. */
export function cellWords(cell: Cell): { word: string; note: string | null } {
    const uses = cell.runs ? `T3 still uses ${cell.runs}` : null;
    switch (cell.status) {
        case 'restart_t3':
            return { word: 'installed', note: `${uses ?? 'T3 still uses an older one'} · restart T3` };
        case 'behind':
            return { word: 'behind', note: uses };
        case 'not_installed':
            return { word: 'not installed', note: 'a relaunch installs it' };
        case 'off':
            return { word: 'turned off', note: null };
        case 'up_to_date':
            return { word: 'up to date', note: null };
        case 'unknown':
            return { word: 'unknown', note: uses };
        case 'absent':
            return { word: 'no agent CLI for it', note: null };
    }
}

/** One model T3 says waits for a newer agent CLI, with the Boxes it waits on. */
export interface WaitingGroup {
    key: string;
    model: string;
    provider: string;
    needs: string;
    boxes: WaitingModel[];
}

/** `waiting` grouped by model and the version it needs, in the order each model first appears. */
export function waitingGroups(waiting: WaitingModel[]): WaitingGroup[] {
    const groups = new Map<string, WaitingGroup>();
    for (const entry of waiting) {
        const key = `${entry.provider}:${entry.slug}:${entry.needs}`;
        const group = groups.get(key) ?? {
            key,
            model: entry.model,
            provider: entry.provider,
            needs: entry.needs,
            boxes: [],
        };
        group.boxes.push(entry);
        groups.set(key, group);
    }
    return [...groups.values()];
}
