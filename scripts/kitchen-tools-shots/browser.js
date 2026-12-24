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

        // The Boxes behind on Codex: the Codex row's count is a button titled
        // "Show the Boxes behind on Codex" (Counts in resources/js/pages/Tools/Index.tsx), once in the
        // desktop table and once in the phone list, one of them display:none.
        for (const scheme of ['light', 'dark']) {
            for (const viewport of VIEWPORTS) {
                const { context, page } = await open(browser, viewport, scheme, '/tools?boxes=others');
                const button = page.locator('button[title="Show the Boxes behind on Codex"]:visible').first();
                await button.scrollIntoViewIfNeeded();
                await button.click();
                await page.getByText('Boxes behind on', { exact: false }).first().waitFor({ timeout: 10_000 });
                await shot(page, `tools-others-behind-codex-${viewport.name}-${scheme}`);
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
