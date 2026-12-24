/** What the Tools page (#576) derives from `ToolsOverview`, kept pure so `tests/js` can run it. */

import type { BoxTools, Cell, Counts, ToolRow } from '@/types/tools';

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

/** The cells worth a look without opening the Box: behind or not known. */
export function prominent(cells: ToolCell[]): ToolCell[] {
    return cells.filter(({ cell }) => cell.status === 'behind' || cell.status === 'unknown');
}

/** The Boxes behind on the tool, current or last known: what a click on its count shows. */
export function behindOn(boxes: BoxTools[], key: string): BoxTools[] {
    return boxes.filter((box) => box.cells.some((cell) => cell.key === key && cell.status === 'behind'));
}

/** `2 behind + 1 last known`, `up to date`, `3 unknown`, or `none shown` when no shown Box has the tool. */
export function countsLabel(counts: Counts): { text: string; behind: boolean } {
    const behind = counts.behind + counts.last_known_behind;
    const parts: string[] = [];
    if (counts.behind > 0 && counts.last_known_behind > 0)
        parts.push(`${counts.behind} behind + ${counts.last_known_behind} last known`);
    else if (counts.behind > 0) parts.push(`${counts.behind} behind`);
    else if (counts.last_known_behind > 0) parts.push(`${counts.last_known_behind} behind, last known`);
    if (behind === 0 && counts.up_to_date > 0) parts.push('up to date');
    if (counts.unknown > 0) parts.push(`${counts.unknown} unknown`);
    return { text: parts.length > 0 ? parts.join(' · ') : 'none shown', behind: behind > 0 };
}
