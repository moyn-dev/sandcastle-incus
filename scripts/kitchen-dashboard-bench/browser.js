// The browser half of the Dashboard benchmark (#567): in Playwright's Chromium, with the session
// the bench's simulated sign-in made, loads `/` a number of times and writes one JSON line per load.
//
//   node browser.js <config.json>
//
// config: { base, cookies: [Playwright cookie], loads, windowMs, settleMs, scLog, serverLog, out,
//           screenshots: <dir or null>, mode }
//
// Playwright is not a Kitchen dependency: it is loaded from BENCH_PLAYWRIGHT_DIR
// (default ~/bench-tools), a directory with node_modules/playwright.
'use strict';

const fs = require('fs');
const os = require('os');
const path = require('path');

const tools = process.env.BENCH_PLAYWRIGHT_DIR || path.join(os.homedir(), 'bench-tools');
const { chromium } = require(path.join(tools, 'node_modules', 'playwright'));

const config = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const lines = (file) => (fs.existsSync(file) ? fs.readFileSync(file, 'utf8').split('\n').filter(Boolean) : []);
const GITHUB_LINE = 'simulated GitHub answers';

/** Which group a request URL belongs to, for the request counts. */
function group(url, initiator) {
    const { pathname } = new URL(url);
    if (/^\/boxes\/[^/]+\/status$/.test(pathname)) return 'boxes_status';
    if (/^\/boxes\/[^/]+\/t3$/.test(pathname)) return 'boxes_t3';
    if (pathname === '/warnings/count') return 'warnings_count';
    // An XHR or fetch to `/` is an Inertia visit of the Dashboard: in practice its partial reloads.
    if (pathname === '/' && (initiator === 'xhr' || initiator === 'xmlhttprequest' || initiator === 'fetch')) {
        return 'inertia_dashboard';
    }
    return 'other';
}

/** The `sc` calls the stand-in logged between two epoch-millisecond times, by kind. */
function scCalls(from, to) {
    const counts = {};
    for (const line of lines(config.scLog)) {
        const [at, , kind] = line.split('\t');
        if (Number(at) >= from && Number(at) < to) counts[kind] = (counts[kind] || 0) + 1;
    }
    counts.total = Object.values(counts).reduce((a, b) => a + b, 0);
    return counts;
}

const githubCount = () => lines(config.serverLog).filter((line) => line.includes(GITHUB_LINE)).length;

async function load(context, n) {
    const page = await context.newPage();
    // Resource timing keeps 250 entries by default; a minute of polls of 20 cards is more.
    await page.addInitScript(() => performance.setResourceTimingBufferSize(100000));
    let inFlight = 0;
    let lastBoxes = 0;
    // Every request the page started, so a request still waiting at the window's end counts too.
    const started = [];
    const boxesRequest = (request) => new URL(request.url()).pathname.startsWith('/boxes/');
    page.on('request', (request) => {
        started.push({ request, at: Date.now(), done: false });
        if (boxesRequest(request)) {
            inFlight += 1;
            lastBoxes = Date.now();
        }
    });
    const ended = (request) => {
        const entry = started.find((e) => e.request === request);
        if (entry) entry.done = true;
        if (boxesRequest(request)) {
            inFlight -= 1;
            lastBoxes = Date.now();
        }
    };
    page.on('requestfinished', ended);
    page.on('requestfailed', ended);

    const githubBefore = githubCount();
    const t0 = Date.now();
    const response = await page.goto(`${config.base}/`, { waitUntil: 'load', timeout: 300_000 });
    const loadedAt = Date.now();

    // "Last Box card complete": after the load event, wait until no request to `/boxes/*` has been
    // in flight for `settleMs` (3 s), and take the responseEnd of the last `/boxes/*` request that
    // ended before that quiet moment. A card is complete once its status and T3 reads answered; the
    // first round of those reads is what a person waits for. Polls that start later (every 30 s
    // and 45 s) come after the quiet moment and are not counted. If the page never goes quiet within
    // the window, the result is null and `cards_settled` is false.
    let settled = false;
    // The window is the load itself and `windowMs` after its load event.
    const windowEnd = loadedAt + config.windowMs;
    while (Date.now() < windowEnd) {
        if (inFlight === 0 && Date.now() - Math.max(lastBoxes, loadedAt) >= config.settleMs) {
            settled = true;
            break;
        }
        await sleep(100);
    }
    const settledAt = Date.now();
    const quietAfter = settledAt - t0 - config.settleMs;
    const atSettle = await page.evaluate(() => ({
        dom: document.getElementsByTagName('*').length,
        boxesEnds: performance
            .getEntriesByType('resource')
            .filter((e) => new URL(e.name).pathname.startsWith('/boxes/'))
            .map((e) => e.responseEnd),
    }));
    const boxesEnds = atSettle.boxesEnds.filter((end) => end <= quietAfter + 1);
    const lastCard = settled && boxesEnds.length ? Math.max(...boxesEnds) : null;

    if (config.screenshots && n === 0) {
        await page.screenshot({ path: path.join(config.screenshots, `${config.mode}-1280x800.png`) });
    }

    const remaining = windowEnd - Date.now();
    if (remaining > 0) await sleep(remaining);

    const timing = await page.evaluate((windowMs) => {
        // performance times count from navigation start (t0).
        const nav = performance.getEntriesByType('navigation')[0];
        const resources = performance
            .getEntriesByType('resource')
            .filter((e) => e.startTime < windowMs)
            .map((e) => ({
                name: e.name,
                initiator: e.initiatorType,
                encoded: e.encodedBodySize,
                decoded: e.decodedBodySize,
                transfer: e.transferSize,
            }));
        return {
            responseEnd: nav.responseEnd,
            responseStart: nav.responseStart,
            document: { encoded: nav.encodedBodySize, decoded: nav.decodedBodySize, transfer: nav.transferSize },
            resources,
        };
    }, windowEnd - t0);

    // Counts: every request started in the window (the document itself not counted), from
    // Playwright's events. Bytes: the requests that completed in it, from resource timing.
    const groups = {};
    const slot = (g) => (groups[g] ||= { requests: 0, unfinished: 0, transfer: 0, encoded: 0, decoded: 0 });
    for (const { request, at, done } of started) {
        if (request.resourceType() === 'document' || at >= windowEnd) continue;
        const g = slot(group(request.url(), request.resourceType()));
        g.requests += 1;
        if (!done) g.unfinished += 1;
    }
    for (const r of timing.resources) {
        const g = slot(group(r.name, r.initiator));
        g.transfer += r.transfer;
        g.encoded += r.encoded;
        g.decoded += r.decoded;
    }
    const sum = (key) => timing.document[key] + timing.resources.reduce((a, r) => a + r[key], 0);
    await page.close();

    return {
        mode: config.mode,
        load: n + 1,
        document_status: response ? response.status() : null,
        document_ttfb_ms: Math.round(timing.responseStart),
        document_ms: Math.round(timing.responseEnd),
        last_card_ms: lastCard === null ? null : Math.round(lastCard),
        cards_settled: settled,
        dom_elements: atSettle.dom,
        requests: Object.fromEntries(Object.entries(groups).map(([g, v]) => [g, v.requests])),
        unfinished: Object.values(groups).reduce((a, v) => a + v.unfinished, 0),
        // transferSize: what crossed the network, headers included, 0 for a cache hit.
        bytes_transferred: sum('transfer'),
        bytes_encoded: sum('encoded'),
        bytes_decoded: sum('decoded'),
        bytes_by_group: groups,
        document_bytes: timing.document,
        sc_calls: scCalls(t0, windowEnd),
        github_answers: githubCount() - githubBefore,
    };
}

async function phone(browser, context) {
    const cookies = await context.cookies();
    const small = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 1 });
    await small.addCookies(cookies);
    const page = await small.newPage();
    await page.goto(`${config.base}/`, { waitUntil: 'load', timeout: 300_000 });
    await page.waitForLoadState('networkidle', { timeout: 30_000 }).catch(() => {});
    await page.screenshot({ path: path.join(config.screenshots, `${config.mode}-390x844.png`) });
    await small.close();
}

(async () => {
    const browser = await chromium.launch();
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 1 });
    try {
        // The session of the simulated sign-in the bench made in fast mode: a sign-in now would ask
        // simulated GitHub for the membership, and a slow or silent GitHub would refuse it.
        await context.addCookies(config.cookies);
        for (let n = 0; n < config.loads; n += 1) {
            const result = await load(context, n);
            fs.appendFileSync(config.out, `${JSON.stringify(result)}\n`);
            process.stderr.write(
                `  ${config.mode} load ${n + 1}: document ${result.document_ms} ms, last card ${result.last_card_ms} ms, ` +
                    `${Object.values(result.requests).reduce((a, b) => a + b, 0)} requests, sc ${result.sc_calls.total}\n`,
            );
        }
        if (config.screenshots) await phone(browser, context);
    } finally {
        await browser.close();
    }
})().catch((error) => {
    console.error(error);
    process.exit(1);
});
