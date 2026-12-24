// What the Tools page (#576) derives from its props, as `components/toolsView.ts` does it.
// Run with `npm run test:js`: Node strips the module's types itself.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
    boxSummary,
    cellsOf,
    cellWords,
    countsLabel,
    outdatedOn,
    prominent,
    waitingGroups,
} from '../../resources/js/components/toolsView.ts';

const tool = (key) => ({ key, kind: 'tool', label: key });
const box = (machine, cells) => ({ machine, cells: Object.entries(cells).map(([key, status]) => ({ key, status })) });

test('a click on a count shows the Boxes behind on that tool or waiting for a T3 restart to use it', () => {
    const boxes = [
        box('a', { codex: 'behind', node: 'up_to_date' }),
        box('b', { codex: 'up_to_date', node: 'behind' }),
        box('c', { codex: 'restart_t3' }),
        box('d', { codex: 'not_installed' }),
        box('e', { codex: 'off' }),
    ];
    assert.deepEqual(
        outdatedOn(boxes, 'codex').map((b) => b.machine),
        ['a', 'c', 'd'],
    );
    assert.deepEqual(outdatedOn(boxes, 'gone'), []);
});

test('cells follow the order of the tools, and behind, restart and unknown ones are prominent', () => {
    const cells = cellsOf(box('a', { node: 'unknown', codex: 'up_to_date', t3: 'restart_t3', extra: 'behind' }), [
        tool('codex'),
        tool('node'),
        tool('t3'),
    ]);
    assert.deepEqual(
        cells.map((c) => c.tool.key),
        ['codex', 'node', 't3'],
    );
    assert.deepEqual(
        prominent(cells).map((c) => c.tool.key),
        ['node', 't3'],
    );
});

test('counts say behind and restart T3 apart, last known, up to date and unknown', () => {
    const counts = (c) => ({
        behind: 0,
        up_to_date: 0,
        last_known_behind: 0,
        restart_t3: 0,
        last_known_restart_t3: 0,
        not_installed: 0,
        last_known_not_installed: 0,
        off: 0,
        unknown: 0,
        absent: 0,
        ...c,
    });
    assert.deepEqual(countsLabel(counts({ behind: 2, last_known_behind: 1 })), {
        text: '2 behind + 1 last known',
        outdated: true,
    });
    assert.deepEqual(countsLabel(counts({ last_known_behind: 1 })), { text: '1 behind, last known', outdated: true });
    assert.deepEqual(countsLabel(counts({ restart_t3: 1, up_to_date: 2 })), {
        text: '1 restart T3',
        outdated: true,
    });
    assert.deepEqual(countsLabel(counts({ behind: 1, last_known_restart_t3: 2 })), {
        text: '1 behind · 2 restart T3, last known',
        outdated: true,
    });
    assert.deepEqual(countsLabel(counts({ not_installed: 2, up_to_date: 5 })), {
        text: '2 not installed',
        outdated: true,
    });
    assert.deepEqual(countsLabel(counts({ up_to_date: 2, off: 3 })), { text: 'up to date', outdated: false });
    assert.deepEqual(countsLabel(counts({ up_to_date: 3, unknown: 1 })), {
        text: 'up to date · 1 unknown',
        outdated: false,
    });
    assert.deepEqual(countsLabel(counts({ absent: 2 })), { text: 'none shown', outdated: false });
});

test('an installed tool the running T3 keeps older says it is installed and that T3 must restart', () => {
    assert.deepEqual(cellWords({ status: 'restart_t3', version: '0.180.0', runs: '0.174.0' }), {
        word: 'installed',
        note: 'T3 still uses 0.174.0 · restart T3',
    });
    assert.deepEqual(cellWords({ status: 'behind', version: '0.177.0', runs: '0.174.0' }), {
        word: 'behind',
        note: 'T3 still uses 0.174.0',
    });
    assert.deepEqual(cellWords({ status: 'behind', version: '0.177.0', runs: null }), { word: 'behind', note: null });
    assert.deepEqual(cellWords({ status: 'not_installed', version: null, runs: null }), {
        word: 'not installed',
        note: 'a relaunch installs it',
    });
});

test("a Box's summary names what a relaunch and what a T3 restart would move", () => {
    assert.equal(boxSummary({ behind: 2, restart_t3: 1, not_installed: 0 }), '2 behind · 1 restart T3');
    assert.equal(boxSummary({ behind: 0, restart_t3: 1, not_installed: 0 }), '1 restart T3');
    assert.equal(boxSummary({ behind: 8, restart_t3: 0, not_installed: 1 }), '8 behind · 1 not installed');
    assert.equal(boxSummary({ behind: 0, restart_t3: 0, not_installed: 0 }), null);
});

test('models that wait are grouped by model and needed version, each with its Boxes', () => {
    const waiting = (box_id, needs, has) => ({
        box_id,
        machine: `m-${box_id}`,
        provider: 'codex',
        slug: 'gpt-6.3-astra',
        model: 'GPT-6.3 Astra',
        needs,
        has,
        installed: null,
        checked_at: null,
        installed_suffices: false,
    });
    const groups = waitingGroups([
        waiting('B-1', '0.180.0', '0.174.0'),
        waiting('B-2', '0.180.0', null),
        waiting('B-3', '0.181.0', '0.180.0'),
    ]);
    assert.deepEqual(
        groups.map((group) => [group.needs, group.boxes.map((box) => [box.box_id, box.has])]),
        [
            [
                '0.180.0',
                [
                    ['B-1', '0.174.0'],
                    ['B-2', null],
                ],
            ],
            ['0.181.0', [['B-3', '0.180.0']]],
        ],
    );
});
