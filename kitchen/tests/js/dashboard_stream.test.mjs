// The Dashboard's stream and reloads (#567), as `hooks/useDashboardStream.ts` runs them, on simulated timers.
// Run with `npm run test:js`.
import assert from 'node:assert/strict';
import { beforeEach, mock, test } from 'node:test';

import './support/register.mjs';

const { render } = await import('react');
const { answer, reloads } = await import('@inertiajs/react');
const { default: useDashboardStream, useStatesFollowUp } =
    await import('../../resources/js/hooks/useDashboardStream.ts');
const { AUTHORIZED_FOR_MS } = await import('../../resources/js/hooks/dashboardState.ts');

/** The streams the page opened, which send nothing unless a test makes them. */
const opened = [];
class QuietEventSource {
    constructor(url) {
        this.url = url;
        this.closed = false;
        opened.push(this);
    }
    addEventListener() {}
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
    reloads.length = 0;
    answer.props = {};
    globalThis.EventSource = QuietEventSource;
});

test('a stream that stays quiet counts as failed, so the page ends in the fallback', () => {
    const unmount = render(() => useDashboardStream('active', frame()));

    // Each quiet open is closed by the watchdog after 40 seconds, then retried after 1, 2, 5, 10 and 30 seconds.
    seconds(10 * 60);
    const first = reloads.findIndex((reload) => reload.headers?.['X-Dashboard-Fallback'] === '1');
    assert.ok(first >= 0, `the page fell back after ${opened.length} quiet opens`);
    assert.ok(opened.length <= 8, `${opened.length} opens`);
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
