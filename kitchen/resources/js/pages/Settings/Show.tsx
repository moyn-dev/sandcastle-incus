import { Link, usePage } from '@inertiajs/react';
import { useState, type ReactNode } from 'react';

import When from '@/components/When';
import AppLayout from '@/layouts/AppLayout';
import type { SharedProps } from '@/types/shared';

interface Props {
    version: string;
    /** Whether the Kitchen holds a GitHub token for the person in this session. */
    github_signed_in: boolean;
    launch_project: string | null;
    admin: boolean;
    jot: { token: boolean; identity: string | null; linked_at: string | null };
    cli_tokens: { name: string; created_at: string; last_used_at: string | null }[];
    mcp_url: string;
    cleanup: { mode: 'off' | 'report' | 'act'; idle_days: string; stopped_days: string; closed_days: string };
    /** The person's T3 hub (#445), when they chose one. */
    t3_hub: { machine: string; auto_link: boolean } | null;
    /** The pages Settings links to; the secrets pages are those of the repositories of the person's Boxes. */
    links: {
        jot: string;
        t3_hub: string;
        cleanup: string;
        statistics: string;
        /** The Link preview of an X post (#613). */
        link_previews: string;
        sign_out: string;
        github_app: string | null;
        /** X's app-only key (#613), for a Kitchen admin. */
        x_key: string | null;
        secrets: { repository: string; href: string }[];
    };
}

function Card({ title, children }: { title: string; children: ReactNode }) {
    return (
        <section className="rounded-xl border border-border px-5 py-4">
            <h2 className="mt-0">{title}</h2>
            <div className="divide-y divide-border">{children}</div>
        </section>
    );
}

function Row({ children, action }: { children: ReactNode; action?: ReactNode }) {
    return (
        <div className="flex flex-wrap items-center justify-between gap-3 py-2.5">
            <div className="min-w-0">{children}</div>
            {action}
        </div>
    );
}

function CopyButton({ text }: { text: string }) {
    const [copied, setCopied] = useState(false);
    return (
        <button
            type="button"
            onClick={() => {
                void navigator.clipboard.writeText(text).then(() => setCopied(true));
            }}
        >
            {copied ? 'Copied' : 'Copy'}
        </button>
    );
}

function cleanupSummary(cleanup: Props['cleanup']): string {
    if (cleanup.mode === 'off') return 'off';
    const rule = `stops a Box idle for ${cleanup.idle_days} days, deletes it ${cleanup.stopped_days} days after (${cleanup.closed_days} when its issue is closed)`;
    return cleanup.mode === 'report' ? `reports only: ${rule}` : rule;
}

/** Settings (#428): cards that link to the Kitchen's other pages, and sign out. */
export default function Show({
    version,
    github_signed_in,
    launch_project,
    admin,
    jot,
    cli_tokens,
    mcp_url,
    cleanup,
    t3_hub,
    links,
}: Props) {
    const { user } = usePage<SharedProps>().props;

    return (
        <AppLayout>
            <h1>Settings</h1>
            <div className="grid gap-4">
                <Card title="Account">
                    <Row
                        action={
                            <Link href={links.sign_out} method="post" as="button">
                                Sign out
                            </Link>
                        }
                    >
                        <span className="flex items-center gap-2">
                            {user?.avatar_url && <img src={user.avatar_url} alt="" className="h-7 w-7 rounded-full" />}
                            <strong>{user?.login}</strong>
                        </span>
                    </Row>
                    <Row action={!github_signed_in && <a href="/auth/github/redirect">Sign in with GitHub</a>}>
                        GitHub:{' '}
                        <span className="text-muted">
                            {github_signed_in ? 'signed in' : 'sign in again to see others’ Boxes'}
                        </span>
                    </Row>
                    {launch_project && (
                        <Row action={admin && <span className="text-sm text-muted">admin</span>}>
                            Launch Project <code>{launch_project}</code>
                        </Row>
                    )}
                </Card>
                <Card title="Connections">
                    <Row action={<Link href={links.jot}>{jot.token ? 'Update' : 'Set up'}</Link>}>
                        <Link href={links.jot}>jot</Link>{' '}
                        <span className="text-muted">
                            {jot.token ? 'token saved' : 'no token'}
                            {jot.identity && jot.linked_at && (
                                <>
                                    , identity <code>{jot.identity}</code> linked <When at={jot.linked_at} />
                                </>
                            )}
                        </span>
                    </Row>
                    <Row>
                        CLI tokens{' '}
                        <span className="text-muted">
                            {cli_tokens.length === 0
                                ? 'none: sc kitchen sign-in makes one'
                                : `${cli_tokens.length} (${cli_tokens.map((token) => token.name).join(', ')})`}
                        </span>
                        {cli_tokens.length > 0 && (
                            <div className="text-sm text-muted">
                                List and revoke them with <code>sc kitchen token list</code> and{' '}
                                <code>sc kitchen token revoke</code>.
                            </div>
                        )}
                    </Row>
                    <Row action={<CopyButton text={mcp_url} />}>
                        MCP endpoint <code>{mcp_url}</code>
                    </Row>
                </Card>
                <Card title="T3 hub">
                    <Row action={<Link href={links.t3_hub}>{t3_hub ? 'Open' : 'Set up'}</Link>}>
                        <Link href={links.t3_hub}>T3 hub</Link>{' '}
                        <span className="text-muted">
                            {t3_hub ? (
                                <>
                                    <code>{t3_hub.machine}</code>
                                    {t3_hub.auto_link ? ', new Boxes join it' : ', new Boxes join it only when asked'}
                                </>
                            ) : (
                                'none: one of your Boxes whose agents can work on all your other Boxes'
                            )}
                        </span>
                    </Row>
                </Card>
                <Card title="Boxes">
                    <Row action={<Link href={links.cleanup}>Open</Link>}>
                        <Link href={links.cleanup}>Cleanup</Link>{' '}
                        <span className="text-muted">{cleanupSummary(cleanup)}</span>
                    </Row>
                    <Row action={<Link href={links.statistics}>Open</Link>}>
                        <Link href={links.statistics}>Statistics</Link>{' '}
                        <span className="text-muted">of all the Boxes you can see</span>
                    </Row>
                    <Row action={<Link href={links.link_previews}>Open</Link>}>
                        <Link href={links.link_previews}>Link previews</Link>{' '}
                        <span className="text-muted">an X post, its summary and a prompt for a Box</span>
                    </Row>
                    <Row>
                        Repository secrets{' '}
                        {links.secrets.length === 0 ? (
                            <span className="text-muted">
                                at <code>/&lt;owner&gt;/&lt;repo&gt;/secrets</code>
                            </span>
                        ) : (
                            <span className="flex flex-wrap gap-x-3">
                                {links.secrets.map((secrets) => (
                                    <Link key={secrets.href} href={secrets.href}>
                                        {secrets.repository}
                                    </Link>
                                ))}
                            </span>
                        )}
                    </Row>
                    {links.github_app && (
                        <Row action={<Link href={links.github_app}>Open</Link>}>
                            <Link href={links.github_app}>GitHub App</Link>
                        </Row>
                    )}
                    {links.x_key && (
                        <Row action={<Link href={links.x_key}>Open</Link>}>
                            <Link href={links.x_key}>X key</Link>{' '}
                            <span className="text-muted">for link previews of X posts</span>
                        </Row>
                    )}
                </Card>
            </div>
            <p className="text-sm text-muted">
                Version <code>{version}</code>
            </p>
        </AppLayout>
    );
}
