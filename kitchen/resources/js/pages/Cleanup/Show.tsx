import { router, usePoll } from '@inertiajs/react';
import { useEffect } from 'react';

import AppLayout from '@/layouts/AppLayout';
import type { CleanupMode, CleanupOutlook, CleanupRules, CleanupRun } from '@/types/cleanup';

interface Props {
    mode: CleanupMode;
    /** The Kitchen admin who set the mode in this page; `null` while the deploy's value holds. */
    mode_set_by: string | null;
    mode_set_at: string | null;
    can_administer: boolean;
    rules: CleanupRules;
    /** A run is going on. */
    running: boolean;
    runs: CleanupRun[];
    /** Empty while Cleanup is off. */
    boxes: CleanupOutlook[];
    sandcastle_error: string | null;
}

const MODE_SENTENCES: Record<CleanupMode, string> = {
    off: 'It is off: a Box stays until its launcher deletes it.',
    report: 'It only reports: nothing is stopped or deleted, and this page says what would be.',
    act: 'It is on: idle Boxes are stopped, and stopped Boxes with all work pushed are deleted.',
};

const MODE_BUTTONS: Record<CleanupMode, string> = {
    off: 'Turn it off',
    report: 'Only report',
    act: 'Turn it on',
};

function setMode(mode: CleanupMode) {
    if (mode === 'act' && !window.confirm('Stop and delete unused Boxes from now on, without asking?')) {
        return;
    }
    router.put('/cleanup/mode', { mode }, { preserveScroll: true });
}

function next(box: CleanupOutlook, mode: CleanupMode): string {
    const would = mode === 'act' ? '' : 'would be ';
    if (box.action === 'stop') {
        return `${would}stopped after ${box.due}, unless someone works on it`;
    }
    if (box.action === 'delete') {
        return `${would}deleted after ${box.due}`;
    }

    return 'kept';
}

export default function Show({
    mode,
    mode_set_by,
    mode_set_at,
    can_administer,
    rules,
    running,
    runs,
    boxes,
    sandcastle_error,
}: Props) {
    const { start, stop } = usePoll(
        3000,
        { only: ['running', 'runs', 'boxes', 'sandcastle_error'] },
        { autoStart: false },
    );

    useEffect(() => {
        if (running) {
            start();
        } else {
            stop();
        }
    }, [running, start, stop]);

    return (
        <AppLayout>
            <h1>Cleanup of unused Boxes</h1>
            <p>
                The Kitchen can stop Boxes nobody uses, and delete them later, so that they do not pile up.{' '}
                <strong>{MODE_SENTENCES[mode]}</strong>
            </p>
            <p className="text-sm text-muted">
                {mode_set_by
                    ? `Set by ${mode_set_by} on ${mode_set_at}.`
                    : 'This is what the operator set at deploy. No Kitchen admin has changed it.'}
            </p>

            {can_administer ? (
                <p className="flex flex-wrap gap-2">
                    {(['off', 'report', 'act'] as const)
                        .filter((other) => other !== mode)
                        .map((other) => (
                            <button key={other} type="button" onClick={() => setMode(other)}>
                                {MODE_BUTTONS[other]}
                            </button>
                        ))}
                    {mode !== 'off' && (
                        <button
                            type="button"
                            disabled={running}
                            onClick={() => router.post('/cleanup/runs', {}, { preserveScroll: true })}
                        >
                            Run it now
                        </button>
                    )}
                </p>
            ) : (
                <p className="text-sm text-muted">Only a Kitchen admin changes the mode or starts a run.</p>
            )}

            <h2>The rules</h2>
            {rules.error && <p role="alert">{rules.error}. Cleanup does nothing until the operator fixes it.</p>}
            <p>
                Every {rules.every_hours} hours the Kitchen asks each running Box when someone last worked there. Then:
            </p>
            <ul>
                <li>
                    <strong>Unused for {rules.idle_days} days: the Box is stopped.</strong> Unused means no agent
                    running, no message and no thread opened in T3, and no agent session written. Nothing is lost:
                    launching the Box again starts it.
                </li>
                <li>
                    <strong>Stopped for {rules.stopped_days} days: the Box is deleted</strong>, or after{' '}
                    {rules.closed_days} days when its issue or pull request is known to be closed or merged. Its agent
                    sessions are archived first.
                </li>
                <li>
                    <strong>Work that was not pushed is never deleted.</strong> A Box is deleted only when everything on
                    it was committed and pushed when it was stopped, and still is when the Kitchen asks again right
                    before deleting. Any other Box stays until its launcher deletes it.
                </li>
                <li>
                    <strong>A Box that cannot be read is kept.</strong> When the Kitchen cannot tell whether a Box is
                    used, it leaves it alone. After three readings in a row that failed it stops asking the Box and
                    lists it below as needing a person.
                </li>
            </ul>

            <h2>What it did</h2>
            {running && <p role="status">A run is going on right now.</p>}
            {runs.length === 0 ? (
                <p className="text-muted">It has not run yet.</p>
            ) : (
                <table>
                    <thead>
                        <tr>
                            <th>When</th>
                            <th>What happened</th>
                        </tr>
                    </thead>
                    <tbody>
                        {runs.map((run) => (
                            <tr key={run.id}>
                                <td className="whitespace-nowrap align-top">
                                    {run.started_at}
                                    <br />
                                    <small className="text-muted">
                                        {run.mode === 'act' ? 'acting' : 'report only'}, by {run.by ?? 'the scheduler'}
                                    </small>
                                </td>
                                <td>
                                    <span className={run.state === 'failed' ? 'text-bad' : undefined}>
                                        {run.state}
                                        {run.summary && `: ${run.summary}`}
                                    </span>
                                    {run.notes.map((note) => (
                                        <div key={note.id}>
                                            {note.machine}: {note.what}
                                            <br />
                                            <small className="text-muted">{note.why}</small>
                                        </div>
                                    ))}
                                </td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}

            {mode !== 'off' && (
                <>
                    <h2>What happens next</h2>
                    {sandcastle_error && <p role="alert">{sandcastle_error}</p>}
                    {boxes.length === 0 && !sandcastle_error ? (
                        <p className="text-muted">No Box that you can see is on Sandcastle.</p>
                    ) : (
                        <table>
                            <thead>
                                <tr>
                                    <th>Box</th>
                                    <th>Last used</th>
                                    <th>Next</th>
                                </tr>
                            </thead>
                            <tbody>
                                {boxes.map((box) => (
                                    <tr key={box.machine}>
                                        <td>
                                            {box.machine}
                                            <br />
                                            <small className="text-muted">{box.state}</small>
                                        </td>
                                        <td>{box.last_used ?? 'not known'}</td>
                                        <td>
                                            {next(box, mode)}
                                            <br />
                                            <small className="text-muted">
                                                {box.why}
                                                {box.note && `. ${box.note}`}
                                            </small>
                                            {box.needs_person && can_administer && (
                                                <>
                                                    <br />
                                                    <button
                                                        type="button"
                                                        disabled={running}
                                                        onClick={() =>
                                                            router.post(
                                                                `/cleanup/boxes/${box.machine}/runs`,
                                                                {},
                                                                { preserveScroll: true },
                                                            )
                                                        }
                                                    >
                                                        Run it now for this Box
                                                    </button>
                                                </>
                                            )}
                                        </td>
                                    </tr>
                                ))}
                            </tbody>
                        </table>
                    )}
                </>
            )}
        </AppLayout>
    );
}
