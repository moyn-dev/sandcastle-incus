// The Dashboard's state between stream events (#567), as `hooks/useDashboardStream.ts` keeps it.
// Run with `npm run test:js`: Node strips the module's types itself.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { initial, onEnd, othersExpired, reduce, runningJobs } from '../../resources/js/hooks/dashboardState.ts';
import { githubOf } from '../../resources/js/components/cardGitHub.ts';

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
        update: { now, authorized_at: new Date().toISOString(), cards: [], reads: {}, order: null, panels: {} },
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
        update: {
            now,
            authorized_at: now,
            cards: [],
            reads: {},
            order: null,
            panels: { own_running_jobs: 3, running_jobs: 3 },
        },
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
    const state = initial({
        ...frame([card('ada-kitchen-1', true)], {
            counts_as_of: new Date(counted).toISOString(),
            running_jobs: 3,
            own_running_jobs: 1,
        }),
        // The clocks agree.
        now: new Date(counted).toISOString(),
    });
    assert.equal(runningJobs(state, counted + 60_000), 3, 'others’ two jobs show with their counts');
    assert.equal(runningJobs(state, counted + 5 * 60_000 + 1000), 1, 'past five minutes only the person’s own job');
    const own = reduce(state, {
        type: 'update',
        update: {
            now,
            authorized_at: now,
            cards: [],
            reads: {},
            order: null,
            panels: { own_running_jobs: 0, running_jobs: 0 },
        },
        offset: 0,
    });
    assert.equal(runningJobs(own, counted + 6 * 60_000), 0);
});

test('the age of others’ counts is taken on the Kitchen’s clock, also when the browser’s is a minute behind', () => {
    const kitchenNow = Date.now() + 60_000;
    const counted = new Date(kitchenNow - 4.5 * 60_000).toISOString();
    const state = initial({
        ...frame([card('ada-kitchen-1', true)], { counts_as_of: counted, running_jobs: 3, own_running_jobs: 1 }),
        now: new Date(kitchenNow).toISOString(),
    });
    const browser = Date.now();
    assert.equal(othersExpired(state, browser), false, '4.5 minutes old on the Kitchen');
    assert.equal(runningJobs(state, browser), 3);
    // Five minutes old on the Kitchen, four by the browser's clock alone.
    assert.equal(othersExpired(state, browser + 30_000), true);
    assert.equal(runningJobs(state, browser + 30_000), 1);
});

test('a refusal answer of /status clears GitHub’s fields and the record’s title on the card', () => {
    const row = { title: 'Recorded title 7', issue_state: 'open' };
    const allowed = {
        pull: { number: 15 },
        pulls: [{ number: 15, state: 'open' }],
        title: 'Recorded title 7',
        issue_state: 'open',
        checked_at: now,
        github_hidden: false,
        github_refused: false,
        changes: { summary: 'Claude Code 2.1', count: 1, up_to_date: false, known: { state: 'unknown', why: '' } },
    };
    assert.equal(githubOf(allowed, row).pulls.length, 1);
    const refused = githubOf(
        {
            ...allowed,
            pull: null,
            pulls: [],
            title: null,
            issue_state: null,
            checked_at: null,
            github_hidden: true,
            github_refused: true,
            changes: null,
        },
        row,
    );
    assert.deepEqual(refused, { issueState: null, title: null, pulls: [], checkedAt: null, changes: null });
    assert.equal(githubOf(null, row).title, 'Recorded title 7', 'before any answer, the record’s title');
    assert.deepEqual(githubOf(null, row).pulls, [], 'and no pull request');
});

test('a ping that arrives after a reload started drops the reload’s late answer', () => {
    const state = initial(frame([card('ada-kitchen-1', true)]));
    const started = state.applied;
    const pinged = reduce(state, { type: 'authorized', at: Date.now() });
    const late = reduce(pinged, { type: 'props', frame: frame([]), startedAt: started });
    assert.equal(late, pinged);
});

test('the page reloads once a minute for one reason', () => {
    const storage = new Map();
    globalThis.sessionStorage = {
        getItem: (key) => storage.get(key) ?? null,
        setItem: (key, value) => storage.set(key, value),
    };
    assert.equal(onEnd('signed_out', 1_000_000), 'reload');
    assert.equal(onEnd('signed_out', 1_030_000), 'retry');
    assert.equal(onEnd('error', 1_030_000), 'reload', 'another reason is its own');
    assert.equal(onEnd('signed_out', 1_061_000), 'reload');
});

test('without session storage the page never reloads itself, in any document', async () => {
    const refusing = () => {
        throw new Error('storage refused');
    };
    globalThis.sessionStorage = { getItem: refusing, setItem: refusing };
    // Each import is a new document's module: nothing it keeps in memory survives a reload.
    for (const document of [1, 2, 3]) {
        const fresh = await import(`../../resources/js/hooks/dashboardState.ts?document=${document}`);
        assert.equal(fresh.onEnd('membership', 2_000_000), 'prompt');
        assert.equal(fresh.onEnd('membership', 2_000_001), 'prompt');
    }
    const state = initial(frame([card('ada-kitchen-1', true)]));
    assert.equal(reduce(state, { type: 'prompt' }).reloadPrompt, true, 'the page offers a Reload button');
});

// A card's `v` leaves out when T3 was read (#567): a new frame of the same card, as a reconnect or a reload brings it,
// still renews its T3 part's read and age.
test('a frame with an unchanged card read again renews its T3 age', () => {
    const read = (at) => ({
        ...card('ada-kitchen-1', true),
        t3: {
            state: 'read',
            devices: [],
            threads: [],
            unused_link: false,
            expires_at: null,
            observed_at: at,
            stale: false,
        },
    });
    const before = new Date(Date.parse(now) - 100_000).toISOString();
    const state = initial(frame([read(before)]));
    assert.equal(state.cards['ada-kitchen-1'].t3_age_seconds, 100);

    const again = reduce(state, { type: 'frame', frame: frame([read(now)]), offset: 0 });
    assert.equal(again.cards['ada-kitchen-1'].t3.observed_at, now);
    assert.equal(again.cards['ada-kitchen-1'].t3_age_seconds, 0);
    const same = reduce(again, { type: 'frame', frame: frame([read(now)]), offset: 0 });
    assert.equal(
        same.cards['ada-kitchen-1'],
        again.cards['ada-kitchen-1'],
        'a card read at the same time keeps its object',
    );
});

// The Kitchen reads a card's threads and its T3 part apart (#567). When T3 answers again between the two, the threads
// are still those of the failed read: the page must keep their own time and stale flag, never date them by the T3
// part's new read.
test('an unchanged card read again keeps each part’s own read time', () => {
    const before = new Date(Date.parse(now) - 100_000).toISOString();
    const failed = new Date(Date.parse(now) - 60_000).toISOString();
    const read = (t3At, threadsAt) => ({
        ...card('ada-kitchen-1', true),
        t3: {
            state: 'read',
            devices: [],
            threads: [],
            unused_link: false,
            expires_at: null,
            observed_at: t3At,
            stale: false,
        },
        status: { threads: { observed_at: threadsAt, stale: true, threads: [], t3: null } },
    });
    const state = initial(frame([read(before, failed)]));

    const reads = { 'ada-kitchen-1': { t3: now, threads: failed } };
    const update = reduce(state, {
        type: 'update',
        update: { now, authorized_at: now, cards: [], reads, order: null, panels: {} },
        offset: 0,
    });
    const held = update.cards['ada-kitchen-1'];
    assert.equal(held.t3.observed_at, now, 'the T3 part is read again');
    assert.equal(held.t3_age_seconds, 0);
    assert.equal(held.status.threads.observed_at, failed, 'the threads keep the time of their own read');
    assert.equal(held.status.threads.stale, true);

    const again = reduce(update, { type: 'frame', frame: frame([read(now, failed)]), offset: 0 });
    assert.equal(again.cards['ada-kitchen-1'], held, 'a frame of the same reads keeps the card');
    const later = reduce(again, { type: 'frame', frame: frame([read(now, now)]), offset: 0 });
    assert.equal(later.cards['ada-kitchen-1'].status.threads.observed_at, now, 'a frame brings the threads’ own time');
});
