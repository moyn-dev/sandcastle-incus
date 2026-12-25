// The URLs in the admin GitHub App page's sentences, which the page shows as links (#554).
// Run with `npm run test:js`.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import './support/register.mjs';

const { pieces } = await import('../../resources/js/components/linkedText.ts');

test('a URL at the end of a sentence leaves its period as text', () => {
    assert.deepEqual(pieces('An owner accepts it at https://github.com/organizations/o/settings/installations/77.'), [
        { text: 'An owner accepts it at ' },
        { url: 'https://github.com/organizations/o/settings/installations/77' },
        { text: '.' },
    ]);
});

test('each URL of a sentence is its own piece', () => {
    assert.deepEqual(pieces('Edit https://a.example/x/permissions. Then accept at https://a.example/i/1'), [
        { text: 'Edit ' },
        { url: 'https://a.example/x/permissions' },
        { text: '. Then accept at ' },
        { url: 'https://a.example/i/1' },
    ]);
});

test('a sentence without a URL is one text piece', () => {
    assert.deepEqual(pieces('The App is not installed on o/r, which has a Box.'), [
        { text: 'The App is not installed on o/r, which has a Box.' },
    ]);
});

test('an http GitHub given at deploy is a link too, and other schemes stay text', () => {
    assert.deepEqual(pieces('Edit http://github.local/settings/apps/k and not javascript:alert(1)'), [
        { text: 'Edit ' },
        { url: 'http://github.local/settings/apps/k' },
        { text: ' and not javascript:alert(1)' },
    ]);
});
