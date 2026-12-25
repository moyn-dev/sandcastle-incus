import { router, useForm } from '@inertiajs/react';
import type { ReactNode } from 'react';

import When from '@/components/When';
import type { ListedWorkstation, RuleScope, WorkstationAccess, WorkstationRule } from '@/types/workstations';

const LEFT_BEHIND =
    'Its agents could run commands on a linked Box. Only relaunching or deleting a Box clears what they may have left there.';

const SCOPES: Record<RuleScope, string> = {
    repository: 'Repository',
    owner: 'Owner',
    everything_else: 'Everything else',
};

const operates = (access: WorkstationAccess) => access !== 'read-only';

function idOf(workstation: ListedWorkstation): number {
    return Number(workstation.id.slice(2));
}

/** One Workstation: what it is, its access, the last reports of its links, and Remove. */
function WorkstationRow({ workstation, levels }: { workstation: ListedWorkstation; levels: WorkstationAccess[] }) {
    const path = `/settings/workstations/${workstation.id}`;
    return (
        <div className="space-y-1.5 py-2.5">
            <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="min-w-0">
                    <span className="mr-2 font-mono text-accent">{workstation.id}</span>
                    <strong>{workstation.name}</strong>
                    {workstation.key_expired && (
                        <span className="ml-2 rounded-full bg-bad/10 px-2 py-0.5 text-xs font-semibold text-bad">
                            key expired
                        </span>
                    )}
                </div>
                <div className="flex items-center gap-2">
                    <label className="flex items-center gap-1.5 text-sm">
                        Access
                        <select
                            aria-label={`Access of ${workstation.name}`}
                            className="mt-0 w-auto"
                            value={workstation.access}
                            onChange={(event) => {
                                const access = event.target.value as WorkstationAccess;
                                if (
                                    operates(workstation.access) &&
                                    !operates(access) &&
                                    !window.confirm(`Lower ${workstation.name} to read-only? ${LEFT_BEHIND}`)
                                )
                                    return;
                                router.put(path, { access }, { preserveScroll: true });
                            }}
                        >
                            {levels.map((level) => (
                                <option key={level} value={level}>
                                    {level}
                                </option>
                            ))}
                        </select>
                    </label>
                    <button
                        type="button"
                        onClick={() => {
                            const warning = operates(workstation.access) ? ` ${LEFT_BEHIND}` : '';
                            if (window.confirm(`Remove ${workstation.name}? Its key stops at once.${warning}`))
                                router.delete(path, { preserveScroll: true });
                        }}
                    >
                        Remove
                    </button>
                </div>
            </div>
            <div className="text-sm text-muted">
                {workstation.hostname} from <code>{workstation.source_ip}</code>, signed up{' '}
                <When at={workstation.created_at} />, last used{' '}
                {workstation.last_used_at ? <When at={workstation.last_used_at} /> : 'never'}
                {workstation.key_expired && ': unused for 90 days, so sign the machine up again or remove it'}
            </div>
            <div className="text-sm text-muted">
                Pair a phone: run <code>t3 pair</code> on this machine. The phone may list its linked Boxes, but a link
                makes no Box an environment the phone works in: it is for the Workstation&rsquo;s agents.
            </div>
            {workstation.links.length > 0 && (
                <ul aria-label={`Links of ${workstation.name}`} className="my-0 text-sm">
                    {workstation.links.map((link) => (
                        <li key={link.box ?? link.machine}>
                            <code>{link.box}</code> {link.machine}: {link.result ?? 'no report yet'}
                            {link.link_until && (
                                <>
                                    , until{' '}
                                    <time dateTime={link.link_until}>
                                        {new Date(link.link_until).toLocaleDateString()}
                                    </time>
                                </>
                            )}
                            {link.reported_at && (
                                <span className="text-muted">
                                    {' '}
                                    (reported <When at={link.reported_at} />)
                                </span>
                            )}
                            {link.message && <div className="text-xs text-muted">{link.message}</div>}
                        </li>
                    ))}
                </ul>
            )}
        </div>
    );
}

function TargetSelect({
    value,
    onChange,
    workstations,
    label,
}: {
    value: number | null;
    onChange: (value: number | null) => void;
    workstations: ListedWorkstation[];
    label: string;
}) {
    return (
        <select
            aria-label={label}
            className="mt-0 w-auto"
            value={value === null ? '' : String(value)}
            onChange={(event) => onChange(event.target.value === '' ? null : Number(event.target.value))}
        >
            {workstations.map((workstation) => (
                <option key={workstation.id} value={idOf(workstation)}>
                    {workstation.name}
                </option>
            ))}
            <option value="">Don&rsquo;t link</option>
        </select>
    );
}

function RuleRow({ rule, workstations }: { rule: WorkstationRule; workstations: ListedWorkstation[] }) {
    const path = `/settings/workstation-rules/${rule.id}`;
    return (
        <div className="flex flex-wrap items-center justify-between gap-3 py-2">
            <span>
                {SCOPES[rule.scope]} {rule.subject && <code>{rule.subject}</code>}
            </span>
            <span className="flex items-center gap-2">
                <TargetSelect
                    label={`Link ${rule.subject || 'everything else'} to`}
                    value={rule.workstation_id}
                    workstations={workstations}
                    onChange={(workstation_id) => router.put(path, { workstation_id }, { preserveScroll: true })}
                />
                <button type="button" onClick={() => router.delete(path, { preserveScroll: true })}>
                    Delete
                </button>
            </span>
        </div>
    );
}

function NewRule({ workstations }: { workstations: ListedWorkstation[] }) {
    const form = useForm<{ scope: RuleScope; subject: string; workstation_id: number | null }>({
        scope: 'repository',
        subject: '',
        workstation_id: workstations[0] ? idOf(workstations[0]) : null,
    });
    return (
        <form
            className="flex flex-wrap items-end gap-2 py-2.5"
            onSubmit={(event) => {
                event.preventDefault();
                form.post('/settings/workstation-rules', {
                    preserveScroll: true,
                    onSuccess: () => form.reset('subject'),
                });
            }}
        >
            <select
                aria-label="Rule for"
                className="mt-0 w-auto"
                value={form.data.scope}
                onChange={(event) => form.setData('scope', event.target.value as RuleScope)}
            >
                {Object.entries(SCOPES).map(([scope, label]) => (
                    <option key={scope} value={scope}>
                        {label}
                    </option>
                ))}
            </select>
            {form.data.scope !== 'everything_else' && (
                <input
                    aria-label="Subject"
                    type="text"
                    className="mt-0 w-auto"
                    placeholder={form.data.scope === 'repository' ? 'owner/repo' : 'owner'}
                    value={form.data.subject}
                    onChange={(event) => form.setData('subject', event.target.value)}
                />
            )}
            <TargetSelect
                label="Link to"
                value={form.data.workstation_id}
                workstations={workstations}
                onChange={(value) => form.setData('workstation_id', value)}
            />
            <button type="submit" disabled={form.processing}>
                Add rule
            </button>
            {(form.errors.subject || form.errors.workstation_id || form.errors.scope) && (
                <p role="alert" className="w-full text-sm text-bad">
                    {form.errors.subject ?? form.errors.workstation_id ?? form.errors.scope}
                </p>
            )}
        </form>
    );
}

/** Settings' Workstations (ADR-0009): the person's machines with T3, and the rules. */
export default function SettingsWorkstations({
    workstations,
    rules,
    levels,
    signUp,
    Card,
}: {
    workstations: ListedWorkstation[];
    rules: WorkstationRule[];
    levels: WorkstationAccess[];
    signUp: string;
    Card: (props: { title: string; children: ReactNode }) => ReactNode;
}) {
    return (
        <>
            <Card title="Workstations">
                <div className="py-2.5 text-sm text-muted">
                    A Workstation is a machine of yours with T3 that links your Boxes, so its agents work on them. Add
                    one by running <code>{signUp}</code> on it. <code>approval-required</code>,{' '}
                    <code>auto-accept-edits</code> and <code>auto</code> give a link the same rights on the Box: only
                    the Workstation&rsquo;s own T3 tells them apart. Lowering the access or removing a Workstation ends
                    its sessions on your Boxes; {LEFT_BEHIND.charAt(0).toLowerCase() + LEFT_BEHIND.slice(1)}
                </div>
                <div className="py-2.5 text-sm text-muted">
                    A task a Workstation&rsquo;s agent sends to a Box with T3&rsquo;s <code>delegate_task</code> runs at
                    the mode the task names, or without one at the mode of the Workstation thread that sends it, and
                    never broader than that thread or the Workstation&rsquo;s Access: a broader one is refused (
                    <code>runtime_mode_escalation_denied</code>). So a thread at <code>approval-required</code> sends
                    tasks that run supervised at every Access that lets it send one (<code>read-only</code> sends none).
                    T3 0.1.17 does not pass an approval such a task asks for back over the link: it shows only on the
                    Box, not on the Workstation or a phone paired with it. Codex on a Box may refuse a task because it
                    comes from another agent.
                </div>
                {workstations.length === 0 ? (
                    <div className="py-2.5 text-muted">None yet.</div>
                ) : (
                    workstations.map((workstation) => (
                        <WorkstationRow key={workstation.id} workstation={workstation} levels={levels} />
                    ))
                )}
            </Card>
            <Card title="Link rules">
                <div className="py-2.5 text-sm text-muted">
                    Which Workstation links a Box. The most specific wins: the Box&rsquo;s own Link to, then a rule for
                    its repository, then its owner, then everything else. Without an everything-else rule, a Box no rule
                    names is not linked.
                </div>
                {rules.map((rule) => (
                    <RuleRow key={rule.id} rule={rule} workstations={workstations} />
                ))}
                <NewRule workstations={workstations} />
            </Card>
        </>
    );
}
