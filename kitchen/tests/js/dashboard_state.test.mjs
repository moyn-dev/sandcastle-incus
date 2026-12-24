// The Dashboard's state between stream events (#567), as `hooks/useDashboardStream.ts` keeps it.
// Run with `npm run test:js`: Node strips the module's types itself.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { initial, mayReloadFor, reduce, runningJobs } from '../../resources/js/hooks/dashboardState.ts';

const now = new Date().toISOString();

function card(machine, mine) {
    return { machine, mine, v: `${machine}-1`, t3: null, title: `Title of ${machine}`, status: {} };
}

function frame(cards, panels = {}) {
    return {
        protocol: 1,
        version: 'v',
        now,
        authorized_at: now,
        order: cards.map((card) => card.machine),
        cards,
        panels: {
            counts: { active: 1, mine: 1, others: 1, deleted: 1 },
            counts_as_of: null,
            running_jobs: 2,
            own_running_jobs: 1,
            attention: null,
            warnings: 0,
            archives: [],
            banners: { sandcastle_error: null, states_as_of: null, github_error: null },
            ...panels,
        },
    };
}

test('an ended stream hides the T3 parts until a new frame', () => {
    const state = initial(frame([card('ada-kitchen-1', true)]));
    assert.equal(state.expired, false);

    const ended = reduce(state, { type: 'withhold' });
    assert.equal(ended.expired, true, 'the T3 parts are hidden');
    const ping = reduce(ended, { type: 'authorized', at: Date.now() + 1000 });
    assert.equal(ping.expired, true, 'a late ping brings nothing back');
    const update = reduce(ended, {
        type: 'update',
        update: { now, authorized_at: new Date().toISOString(), cards: [], order: null, panels: {} },
        offset: 0,
    });
    assert.equal(update.expired, true, 'an update brings nothing back either');

    const again = reduce(ended, { type: 'frame', frame: frame([card('ada-kitchen-1', true)]), offset: 0 });
    assert.equal(again.expired, false, 'a new frame decides again');
});

test('others’ numbers stay as the page loaded them while the stream counts the person’s own', () => {
    const state = initial(frame([card('ada-kitchen-1', true)]));
    // The stream sends no number of others.
    const streamed = frame([card('ada-kitchen-1', true)], {
        counts: { active: 1, mine: 2, others: null, deleted: null },
        running_jobs: 0,
        own_running_jobs: 0,
    });
    const next = reduce(state, { type: 'frame', frame: streamed, offset: 0 });
    assert.deepEqual(next.panels.counts, { active: 1, mine: 2, others: 1, deleted: 1 });
    assert.equal(next.panels.running_jobs, 1, 'others’ running job from the load, none of the person’s own');

    const update = reduce(next, {
        type: 'update',
        update: { now, authorized_at: now, cards: [], order: null, panels: { own_running_jobs: 3, running_jobs: 3 } },
        offset: 0,
    });
    assert.equal(update.panels.running_jobs, 4);

    const reloaded = reduce(update, {
        type: 'props',
        frame: frame([], { counts: { active: 0, mine: 0, others: 5, deleted: 0 }, running_jobs: null }),
    });
    assert.equal(reloaded.panels.counts.others, 5, 'a load brings others’ numbers again');
    assert.equal(reloaded.panels.running_jobs, null);
});

test('the badge drops others’ share of the running jobs once their counts are too old to show', () => {
    const counted = Date.now();
    const state = initial(
        frame([card('ada-kitchen-1', true)], {
            counts_as_of: new Date(counted).toISOString(),
            running_jobs: 3,
            own_running_jobs: 1,
        }),
    );
    assert.equal(runningJobs(state, counted + 60_000), 3, 'others’ two jobs show with their counts');
    assert.equal(runningJobs(state, counted + 5 * 60_000), 1, 'past five minutes only the person’s own job');
    const own = reduce(state, {
        type: 'update',
        update: { now, authorized_at: now, cards: [], order: null, panels: { own_running_jobs: 0, running_jobs: 0 } },
        offset: 0,
    });
    assert.equal(runningJobs(own, counted + 6 * 60_000), 0);
});

test('a ping that arrives after a reload started drops the reload’s late answer', () => {
    const state = initial(frame([card('ada-kitchen-1', true)]));
    const started = state.applied;
    const pinged = reduce(state, { type: 'authorized', at: Date.now() });
    const late = reduce(pinged, { type: 'props', frame: frame([]), startedAt: started });
    assert.equal(late, pinged);
});

test('the page reloads once a minute for one reason, also without session storage', () => {
    const storage = new Map();
    globalThis.sessionStorage = {
        getItem: (key) => storage.get(key) ?? null,
        setItem: (key, value) => storage.set(key, value),
    };
    assert.equal(mayReloadFor('signed_out', 1_000_000), true);
    assert.equal(mayReloadFor('signed_out', 1_030_000), false);
    assert.equal(mayReloadFor('error', 1_030_000), true, 'another reason is its own');
    assert.equal(mayReloadFor('signed_out', 1_061_000), true);

    const refusing = () => {
        throw new Error('storage refused');
    };
    globalThis.sessionStorage = { getItem: refusing, setItem: refusing };
    assert.equal(mayReloadFor('membership', 2_000_000), true);
    assert.equal(mayReloadFor('membership', 2_010_000), false, 'the page’s memory keeps the last reload');
});
