// What a card's stop, relaunch or delete came to (#567), as `components/useCardAction.ts` reads the page it got back.
// Run with `npm run test:js`.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import './support/register.mjs';

const { visited } = await import('../../resources/js/components/useCardAction.ts');

test('a card follows the job the Kitchen started for its own Box', () => {
    assert.deepEqual(visited({ started_job: { job: 7, machine: 'ada-kitchen-1' } }, 'ada-kitchen-1'), {
        phase: 'following',
        job: 7,
    });
});

test('a job of another Box is the other tab’s: the card stops waiting and follows nothing', () => {
    assert.equal(visited({ started_job: { job: 8, machine: 'ada-kitchen-2' }, status: null }, 'ada-kitchen-1'), null);
});

test('no job says why', () => {
    assert.deepEqual(
        visited({ started_job: null, status: 'ada-kitchen-1 has an unfinished job already.' }, 'ada-kitchen-1'),
        {
            phase: 'failed',
            message: 'ada-kitchen-1 has an unfinished job already.',
        },
    );
    assert.deepEqual(visited({ started_job: null, status: null }, 'ada-kitchen-1'), {
        phase: 'failed',
        message: 'The Kitchen did not start it.',
    });
});
