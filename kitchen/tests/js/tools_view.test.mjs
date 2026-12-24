// What the Tools page (#576) derives from its props, as `components/toolsView.ts` does it.
// Run with `npm run test:js`: Node strips the module's types itself.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { behindOn, cellsOf, countsLabel, prominent } from '../../resources/js/components/toolsView.ts';

const tool = (key) => ({ key, kind: 'tool', label: key });
const box = (machine, cells) => ({ machine, cells: Object.entries(cells).map(([key, status]) => ({ key, status })) });

test('a click on a count shows the Boxes behind on that tool alone', () => {
    const boxes = [
        box('a', { codex: 'behind', node: 'up_to_date' }),
        box('b', { codex: 'up_to_date', node: 'behind' }),
    ];
    assert.deepEqual(
        behindOn(boxes, 'codex').map((b) => b.machine),
        ['a'],
    );
    assert.deepEqual(behindOn(boxes, 'gone'), []);
});

test('cells follow the order of the tools, and only behind or unknown ones are prominent', () => {
    const cells = cellsOf(box('a', { node: 'unknown', codex: 'up_to_date', extra: 'behind' }), [
        tool('codex'),
        tool('node'),
    ]);
    assert.deepEqual(
        cells.map((c) => c.tool.key),
        ['codex', 'node'],
    );
    assert.deepEqual(
        prominent(cells).map((c) => c.tool.key),
        ['node'],
    );
});

test('counts say behind, last known, up to date and unknown', () => {
    const counts = (c) => ({ behind: 0, up_to_date: 0, last_known_behind: 0, unknown: 0, absent: 0, ...c });
    assert.deepEqual(countsLabel(counts({ behind: 2, last_known_behind: 1 })), {
        text: '2 behind + 1 last known',
        behind: true,
    });
    assert.deepEqual(countsLabel(counts({ last_known_behind: 1 })), { text: '1 behind, last known', behind: true });
    assert.deepEqual(countsLabel(counts({ up_to_date: 3, unknown: 1 })), {
        text: 'up to date · 1 unknown',
        behind: false,
    });
    assert.deepEqual(countsLabel(counts({ absent: 2 })), { text: 'none shown', behind: false });
});
