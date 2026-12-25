import { Form, Link } from '@inertiajs/react';

import AppLayout from '@/layouts/AppLayout';
import type {
    ApprovedWorkstation,
    WorkstationAccess,
    WorkstationApprovalState,
    WorkstationSignUp,
} from '@/types/workstations';

interface Props {
    state: WorkstationApprovalState;
    /** The sign-up the typed code found. */
    sign_up: WorkstationSignUp | null;
    /** The Workstation just approved. */
    workstation: ApprovedWorkstation | null;
    access_levels: WorkstationAccess[];
    error: string | null;
}

const ACCESS_NOTES: Record<WorkstationAccess, string> = {
    auto: 'Agents on the machine run on your Boxes without asking.',
    'read-only': 'The machine reads threads on your Boxes and starts nothing.',
    'approval-required': 'The machine’s own T3 asks before its agents act.',
    'auto-accept-edits': 'The machine’s own T3 accepts edits and asks for the rest.',
    'full-access': 'Also changes T3’s settings and source control on your Boxes.',
};

export default function Approve({ state, sign_up, workstation, access_levels, error }: Props) {
    return (
        <AppLayout>
            {state === 'enter_code' && (
                <>
                    <h1>Add a Workstation</h1>
                    <p>
                        Type the code that <code>sc workstation sign-up</code> shows on the machine.
                    </p>
                    {error && <p role="alert">{error}</p>}
                    <Form action="/settings/workstations/approve" method="post" className="flex flex-wrap gap-2">
                        {({ processing }) => (
                            <>
                                <label htmlFor="workstation-code" className="sr-only">
                                    Code
                                </label>
                                <input
                                    id="workstation-code"
                                    name="code"
                                    type="text"
                                    placeholder="BCDF-GHJK"
                                    className="min-w-0 flex-1 rounded-lg border px-3 py-2 font-mono uppercase"
                                    autoComplete="off"
                                    autoCapitalize="characters"
                                    spellCheck={false}
                                    required
                                />
                                <button type="submit" disabled={processing} className="primary">
                                    Continue
                                </button>
                            </>
                        )}
                    </Form>
                    <p className="text-sm text-muted">
                        Type only a code from a machine you started the sign-up on yourself. Never type a code someone
                        sent you.
                    </p>
                </>
            )}
            {state === 'confirm' && sign_up && (
                <>
                    <h1>Add this machine as a Workstation?</h1>
                    <p className="text-sm text-muted">
                        A machine that calls itself &ldquo;{sign_up.hostname}&rdquo;
                        {sign_up.t3_version && <> with T3 &ldquo;{sign_up.t3_version}&rdquo;</>} asked from{' '}
                        <span className="font-mono">{sign_up.source_ip}</span> at{' '}
                        {new Date(sign_up.started_at).toLocaleString()}.
                    </p>
                    <p>
                        The machine will be able to drive every Box your rules give it, at the access you choose: read
                        its threads, and at any level but read-only, run agents and commands on it.
                    </p>
                    <p role="note">
                        The Kitchen cannot check who controls this machine. Approve only if the code above came from
                        your own machine just now.
                    </p>
                    <p className="text-sm text-muted">
                        A new Workstation gets no Box: you choose its Boxes afterwards.
                    </p>
                    {error && <p role="alert">{error}</p>}
                    <Form action="/settings/workstations/approve" method="post" className="grid gap-3">
                        {({ processing }) => (
                            <>
                                <input type="hidden" name="code" value={sign_up.code} />
                                <input type="hidden" name="confirm" value="1" />
                                <label className="grid gap-1">
                                    <span>Name</span>
                                    <input
                                        name="name"
                                        type="text"
                                        defaultValue={sign_up.hostname}
                                        maxLength={63}
                                        className="rounded-lg border px-3 py-2"
                                    />
                                </label>
                                <fieldset className="grid gap-1">
                                    <legend>Access</legend>
                                    {access_levels.map((level) => (
                                        <label key={level} className="flex gap-2">
                                            <input
                                                type="radio"
                                                name="access"
                                                value={level}
                                                defaultChecked={level === 'auto'}
                                            />
                                            <span>
                                                <span className="font-mono">{level}</span>{' '}
                                                <span className="text-sm text-muted">{ACCESS_NOTES[level]}</span>
                                            </span>
                                        </label>
                                    ))}
                                    <p className="text-sm text-muted">
                                        approval-required, auto-accept-edits and auto give the machine the same scopes
                                        on a Box. Only the machine’s own T3 tells them apart, so against a machine you
                                        do not trust they are one level.
                                    </p>
                                </fieldset>
                                <div>
                                    <button type="submit" disabled={processing} className="primary">
                                        Approve
                                    </button>
                                </div>
                            </>
                        )}
                    </Form>
                </>
            )}
            {state === 'approved' && workstation && (
                <>
                    <h1>Workstation added</h1>
                    <p role="status">
                        &ldquo;{workstation.name}&rdquo; is your Workstation, with access{' '}
                        <span className="font-mono">{workstation.access}</span>. Go back to the machine: it continues by
                        itself.
                    </p>
                </>
            )}
            {state === 'expired' && (
                <>
                    <h1>Sign-up expired</h1>
                    <p role="alert">Start it again on the machine.</p>
                </>
            )}
            <p>
                <Link href="/settings">Back to Settings</Link>
            </p>
        </AppLayout>
    );
}
