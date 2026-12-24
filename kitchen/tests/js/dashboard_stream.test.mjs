// The Dashboard's stream and reloads (#567), as `hooks/useDashboardStream.ts` runs them, on simulated timers.
// Run with `npm run test:js`.
import assert from 'node:assert/strict';
import { beforeEach, mock, test } from 'node:test';

import './support/register.mjs';

const { dispatched, render } = await import('react');
const { answer, answerAll, applied, navigate, reloads, resetRouter } = await import('@inertiajs/react');
const { default: useDashboardStream, useStatesFollowUp } =
    await import('../../resources/js/hooks/useDashboardStream.ts');
const { AUTHORIZED_FOR_MS, initial, reduce } = await import('../../resources/js/hooks/dashboardState.ts');
const { unavailable } = await import('../../resources/js/components/useT3.ts');

/** The streams the page opened, which send nothing unless a test makes them. */
const opened = [];
class QuietEventSource {
    constructor(url) {
        this.url = url;
        this.closed = false;
        opened.push(this);
    }
    addEventListener(name, listener) {
        (this.listeners ??= {})[name] = listener;
    }
    /** Sends one event of this stream, as the Kitchen would. */
    send(name, data) {
        this.listeners[name]({ data: JSON.stringify(data) });
    }
    close() {
        this.closed = true;
    }
}

globalThis.document = { visibilityState: 'visible', addEventListener() {}, removeEventListener() {} };
globalThis.window = {
    setTimeout: (run, ms) => setTimeout(() => run(), ms),
    clearTimeout: (timer) => clearTimeout(timer),
    setInterval: (run, ms) => setInterval(() => run(), ms),
    clearInterval: (timer) => clearInterval(timer),
    /** The window's listeners, by event: `focus` and `online` resume the page. */
    listeners: {},
    addEventListener(name, listener) {
        this.listeners[name] = listener;
    },
    removeEventListener(name) {
        delete this.listeners[name];
    },
    location: { reload() {} },
};

function frame() {
    const now = new Date().toISOString();
    return {
        protocol: 1,
        version: 'v',
        now,
        authorized_at: now,
        order: [],
        cards: [],
        panels: {
            counts: { active: 0, mine: 0, others: 0, deleted: 0 },
            counts_as_of: null,
            running_jobs: 0,
            own_running_jobs: 0,
            attention: null,
            warnings: 0,
            archives: [],
            banners: { sandcastle_error: null, states_as_of: null, github_error: null },
        },
    };
}

function seconds(n) {
    for (let i = 0; i < n; i += 1) mock.timers.tick(1_000);
}

const fallbackReloads = () => reloads.filter((reload) => reload.headers?.['X-Dashboard-Fallback'] === '1');

beforeEach((context) => {
    mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.parse('2026-12-24T12:00:00Z') });
    context.after(() => mock.timers.reset());
    opened.length = 0;
    resetRouter();
    dispatched.length = 0;
    globalThis.EventSource = QuietEventSource;
});

test('a stream that stays quiet counts as failed, so the page ends in the fallback and keeps retrying', () => {
    const unmount = render(() => useDashboardStream('active', frame()));

    // Each quiet open is closed by the watchdog after 40 seconds, then retried after 1, 2, 5, 10 and every 30 seconds.
    seconds(10 * 60);
    assert.ok(fallbackReloads().length > 0, `the page fell back after ${opened.length} quiet opens`);
    assert.ok(opened.length >= 8 && opened.length <= 12, `${opened.length} opens`);
    assert.ok(
        opened.slice(0, -1).every((stream) => stream.closed),
        'one stream open at a time',
    );
    unmount();
});

test('a quiet stream brings a fallback reload before the T3 parts expire, and every 30 seconds after', () => {
    const unmount = render(() => useDashboardStream('active', frame()));

    // The times of the fallback reloads, in seconds since the page loaded.
    const at = [];
    for (let second = 1; second <= 6 * 60; second += 1) {
        seconds(1);
        while (at.length < fallbackReloads().length) at.push(second);
    }
    assert.ok(at[0] <= AUTHORIZED_FOR_MS / 1000, `the first fallback reload at ${at[0]} s`);
    const gaps = at.slice(1).map((second, i) => second - at[i]);
    assert.ok(gaps.length > 0 && Math.max(...gaps) <= 30, `fallback reloads at ${at.join(', ')} s`);
    unmount();
});

test('a frame of the stream stops the fallback reloads', () => {
    const unmount = render(() => useDashboardStream('active', frame()));

    seconds(45);
    assert.ok(fallbackReloads().length > 0);
    const stream = opened.at(-1);
    stream.send('frame', frame());
    const before = fallbackReloads().length;
    // Pings keep the stream alive; no reload runs while it is.
    for (let i = 0; i < 8; i += 1) {
        seconds(15);
        stream.send('ping', { version: 'v', authorized_at: new Date().toISOString() });
    }
    assert.equal(fallbackReloads().length, before);
    unmount();
});

test('a renewal that fails hides the T3 parts once, so a fallback reload may bring them back', () => {
    const unmount = render(() => useDashboardStream('active', frame()));

    const first = opened.at(-1);
    first.send('frame', frame());
    first.send('end', { reason: 'reauth' });
    // The renewed connection and every retry after it fail before a frame.
    for (let i = 0; i < 10; i += 1) {
        opened.at(-1).onerror();
        seconds(31);
    }
    assert.ok(fallbackReloads().length >= 2, `${fallbackReloads().length} fallback reloads`);
    assert.equal(dispatched.filter((action) => action.type === 'withhold').length, 1);
    unmount();
});

test('a focus that reopens a quiet stream does not reset its failures', () => {
    const unmount = render(() => useDashboardStream('active', frame()));

    // A focus every 90 seconds reopens the stream when it is closed or quiet; it delivers nothing either way.
    for (let i = 0; i < 20; i += 1) {
        seconds(90);
        window.listeners.focus();
    }
    assert.ok(fallbackReloads().length > 0, `no fallback after ${opened.length} quiet opens`);
    unmount();
});

test('without a stream the fallback reloads sooner than the T3 parts expire, and says it is the fallback', () => {
    delete globalThis.EventSource;
    const unmount = render(() => useDashboardStream('mine', frame()));

    seconds(AUTHORIZED_FOR_MS / 1000 - 10);
    assert.equal(fallbackReloads().length, 1, 'one reload within the expiry, less the membership’s 10 seconds');
    seconds(AUTHORIZED_FOR_MS / 1000);
    assert.ok(fallbackReloads().length >= 2, 'and again before the next expiry');
    unmount();
});

test('a view without a stream reloads its frame while `sc ls` runs behind it, 12 times at most', () => {
    answer.props = { states_refreshing: true };
    const unmount = render(() => useStatesFollowUp('others', true));

    seconds(60);
    assert.equal(reloads.length, 12);
    assert.ok(reloads.every((reload) => reload.only.includes('boxes') && reload.only.includes('states_refreshing')));
    unmount();
});

test('the follow-up stops once the answer is in', () => {
    answer.props = { states_refreshing: false };
    const unmount = render(() => useStatesFollowUp('others', true));

    seconds(30);
    assert.equal(reloads.length, 1);
    unmount();
});

test('a view with a stream has no follow-up: its stream brings the answer', () => {
    answer.props = { states_refreshing: true };
    const unmount = render(() => useStatesFollowUp('active', true));

    seconds(30);
    assert.equal(reloads.length, 0);
    unmount();
});

// Inertia accepts a late reload of the same component and path: one that answers after the person changed the view
// would put the old view's Boxes and URL back. A navigation's `finish` comes once its page is shown, before React
// cleans up the effects of the old view.
test('a reload never applies after a change of view', () => {
    answer.later = true;
    const unmount = render(() => useDashboardStream('active', frame()));

    // The stream fails and the page asks for its frame; then the person picks another view.
    opened.at(-1).onerror();
    navigate('start');
    // The fallback's next reload falls while the navigation runs.
    seconds(31);
    navigate('finish');
    answerAll();
    // Back or forward fires no navigation: the reload that runs when the view changes is cancelled too.
    opened.at(-1).onerror();
    seconds(31);
    unmount();
    answerAll();
    assert.ok(reloads.length >= 2, `the page asked for its frame ${reloads.length} times`);
    assert.equal(applied.length, 0, `${applied.length} of ${reloads.length} reloads applied`);
});

test('a follow-up never applies after a change of view', () => {
    answer.later = true;
    answer.props = { states_refreshing: true };
    const unmount = render(() => useStatesFollowUp('others', true));

    // A follow-up runs when the person picks another view, and the next one falls while the navigation runs.
    seconds(3);
    navigate('start');
    seconds(3);
    navigate('finish');
    answerAll();
    // Back or forward fires no navigation: the follow-up that runs when the view changes is cancelled too.
    seconds(3);
    unmount();
    answerAll();
    assert.ok(reloads.length >= 2, `the page followed up ${reloads.length} times`);
    assert.equal(applied.length, 0, `${applied.length} of ${reloads.length} follow-ups applied`);
});

/** A running Box's card whose T3 the Kitchen read at `at`. */
function readCard(at) {
    return {
        machine: 'lena-kitchen-7',
        v: 'same',
        t3: {
            state: 'read',
            devices: [],
            threads: [],
            unused_link: false,
            expires_at: null,
            observed_at: at,
            stale: false,
        },
        status: { usage: null, activity: null, threads: { observed_at: at, stale: false, threads: [], t3: null } },
    };
}

// The tick reads every Box's T3 every 15 seconds; a card that did not change is not sent again, its reads' times
// comes alone (#567). The page must age the T3 part from that time, or it would call a healthy Box's T3
// unavailable two minutes after the card last came.
test('a read time renews the T3 part of a card that is not sent again', () => {
    const loaded = frame();
    loaded.cards = [readCard(loaded.now)];
    loaded.order = ['lena-kitchen-7'];
    const unmount = render(() => useDashboardStream('active', loaded));
    const stream = opened.at(-1);
    stream.send('frame', loaded);

    // The page's state as React would hold it: every action applied as it comes.
    let state = initial(loaded);
    const apply = () => {
        for (const action of dispatched.splice(0)) state = reduce(state, action);
    };
    apply();
    for (let i = 0; i < 12; i += 1) {
        seconds(15);
        const now = new Date().toISOString();
        stream.send('update', {
            now,
            authorized_at: now,
            cards: [],
            reads: { 'lena-kitchen-7': { t3: now, threads: now } },
            order: null,
            panels: {},
        });
        apply();
    }

    const card = state.cards['lena-kitchen-7'];
    assert.equal(card.t3.observed_at, new Date().toISOString(), 'the T3 part says when it was read last');
    assert.equal(card.status.threads.observed_at, new Date().toISOString(), 'so do its threads');
    const t3 = { age_seconds: card.t3_age_seconds, received_at: card.received_at };
    assert.equal(unavailable(t3, Date.now()), false, 'three minutes on, the T3 part still shows');
    assert.equal(state.expired, false);
    assert.equal(fallbackReloads().length, 0);
    unmount();
});

// `reads` holds times the page ages the T3 parts from: an array, or a time that does not parse, would turn the age NaN
// and the two-minute check off, so such an update counts as a bad event, as others do.
test('an update with reads that are not times is refused', () => {
    for (const reads of [
        [],
        { 'lena-kitchen-7': 'never' },
        { 'lena-kitchen-7': { t3: 'never', threads: null } },
        { 'lena-kitchen-7': { t3: null, threads: 12 } },
        { 'lena-kitchen-7': [] },
    ]) {
        const loaded = frame();
        loaded.cards = [readCard(loaded.now)];
        loaded.order = ['lena-kitchen-7'];
        const unmount = render(() => useDashboardStream('active', loaded));
        const stream = opened.at(-1);
        stream.send('frame', loaded);
        dispatched.splice(0);
        const now = new Date().toISOString();
        stream.send('update', { now, authorized_at: now, cards: [], reads, order: null, panels: {} });
        const updates = dispatched.splice(0).filter((action) => action.type === 'update');
        assert.equal(updates.length, 0, `reads ${JSON.stringify(reads)} applied`);
        assert.equal(stream.closed, true, `reads ${JSON.stringify(reads)} did not fail the stream`);
        unmount();
    }
});
