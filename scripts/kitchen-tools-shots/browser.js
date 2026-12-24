// Screenshots of the Kitchen's Tools page (#576) in Playwright's Chromium, with the session the
// script's simulated sign-in made.
//
//   node browser.js <config.json>
//
// config: { base, cookies: [Playwright cookie], out }
//
// The app's dark theme is `@media (prefers-color-scheme: dark)` (kitchen/resources/css/app.css),
// so each shot sets `colorScheme`. Playwright is loaded from BENCH_PLAYWRIGHT_DIR (default
// ~/bench-tools), a directory with node_modules/playwright.
'use strict';

const fs = require('fs');
const os = require('os');
const path = require('path');

const tools = process.env.BENCH_PLAYWRIGHT_DIR || path.join(os.homedir(), 'bench-tools');
const { chromium } = require(path.join(tools, 'node_modules', 'playwright'));

const config = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));

const VIEWPORTS = [
    { name: 'desktop', width: 1280, height: 900 },
    { name: 'phone', width: 390, height: 844 },
];
const PAGES = [
    { name: 'tools', url: '/tools' },
    { name: 'tools-others', url: '/tools?boxes=others' },
];

async function open(browser, viewport, scheme, url) {
    const context = await browser.newContext({
        viewport: { width: viewport.width, height: viewport.height },
        deviceScaleFactor: 1,
        colorScheme: scheme,
    });
    await context.addCookies(config.cookies);
    const page = await context.newPage();
    const response = await page.goto(`${config.base}${url}`, { waitUntil: 'load', timeout: 60_000 });
    if (!response || response.status() !== 200) {
        throw new Error(`${url}: HTTP ${response ? response.status() : 'none'}`);
    }
    if (new URL(page.url()).pathname !== new URL(`${config.base}${url}`).pathname) {
        throw new Error(`${url}: landed on ${page.url()}, not signed in?`);
    }
    await page.waitForLoadState('networkidle', { timeout: 30_000 }).catch(() => {});
    await page.getByRole('heading', { name: 'Tools', level: 1 }).waitFor({ timeout: 15_000 });
    return { context, page };
}

async function shot(page, name) {
    const file = path.join(config.out, `${name}.png`);
    await page.screenshot({ path: file, fullPage: true });
    process.stderr.write(`  ${path.basename(file)}\n`);
}

(async () => {
    const browser = await chromium.launch();
    try {
        for (const scheme of ['light', 'dark']) {
            for (const viewport of VIEWPORTS) {
                for (const target of PAGES) {
                    const { context, page } = await open(browser, viewport, scheme, target.url);
                    await shot(page, `${target.name}-${viewport.name}-${scheme}`);
                    await context.close();
                }
            }
        }

        // The Boxes behind on Codex: the Codex row's count is a button titled "Show the Boxes that a
        // relaunch or a T3 restart would move on Codex" (Counts in resources/js/pages/Tools/Index.tsx),
        // once in the desktop table and once in the phone list, one of them display:none.
        for (const scheme of ['light', 'dark']) {
            for (const viewport of VIEWPORTS) {
                const { context, page } = await open(browser, viewport, scheme, '/tools?boxes=others');
                const button = page
                    .locator('button[title="Show the Boxes that a relaunch or a T3 restart would move on Codex"]:visible')
                    .first();
                await button.scrollIntoViewIfNeeded();
                await button.click();
                await page.getByText('Boxes behind on', { exact: false }).first().waitFor({ timeout: 10_000 });
                await shot(page, `tools-others-behind-codex-${viewport.name}-${scheme}`);
                await context.close();
            }
        }

        // Part 2 of #576, each part alone: the grouped waiting models, a failed update, the image
        // history with its first move's releases open, and a Box missing herdr and a pack.
        for (const scheme of ['light', 'dark']) {
            for (const viewport of VIEWPORTS) {
                const { context, page } = await open(browser, viewport, scheme, '/tools');
                for (const [title, name] of [
                    ['Models waiting for an update', 'waiting'],
                    ['Failed updates', 'failed-updates'],
                    ['Image history', 'image-history'],
                ]) {
                    const section = page.locator(`section[aria-label="${title}"]`);
                    if ((await section.count()) === 0) throw new Error(`/tools: no section "${title}"`);
                    if (name === 'image-history') {
                        for (const summary of await section.locator('details > summary').all()) await summary.click();
                    }
                    await section.screenshot({ path: path.join(config.out, `tools-${name}-${viewport.name}-${scheme}.png`) });
                    process.stderr.write(`  tools-${name}-${viewport.name}-${scheme}.png\n`);
                }
                const card = page.locator('li', { hasText: 'ada-kitchen-103' }).filter({ has: page.locator('.font-mono') }).last();
                await card.scrollIntoViewIfNeeded();
                await card.screenshot({ path: path.join(config.out, `tools-not-installed-${viewport.name}-${scheme}.png`) });
                process.stderr.write(`  tools-not-installed-${viewport.name}-${scheme}.png\n`);
                await context.close();
            }
        }

        // A running Box of ada's has the Dashboard's relaunch button (RelaunchButton in
        // components/BoxButtons.tsx); its sheet is a dialog, shot as the screen shows it.
        for (const scheme of ['light', 'dark']) {
            for (const viewport of VIEWPORTS) {
                const { context, page } = await open(browser, viewport, scheme, '/tools');
                const buttons = page.locator('button[title="What a relaunch changes, then relaunch"]:visible');
                const count = await buttons.count();
                if (count === 0) throw new Error('/tools: no relaunch button: no running Box of ada is shown');
                process.stderr.write(`  ${count} relaunch buttons on /tools (${viewport.name}, ${scheme})\n`);
                const button = buttons.first();
                await button.scrollIntoViewIfNeeded();
                await page.screenshot({ path: path.join(config.out, `tools-relaunch-button-${viewport.name}-${scheme}.png`) });
                process.stderr.write(`  tools-relaunch-button-${viewport.name}-${scheme}.png\n`);
                await button.click();
                const sheet = page.getByRole('dialog').first();
                await sheet.waitFor({ timeout: 15_000 });
                await page.waitForLoadState('networkidle', { timeout: 15_000 }).catch(() => {});
                await page.waitForTimeout(500);
                await page.screenshot({ path: path.join(config.out, `tools-relaunch-sheet-${viewport.name}-${scheme}.png`) });
                process.stderr.write(`  tools-relaunch-sheet-${viewport.name}-${scheme}.png\n`);
                await context.close();
            }
        }
    } finally {
        await browser.close();
    }
})().catch((error) => {
    console.error(error);
    process.exit(1);
});
