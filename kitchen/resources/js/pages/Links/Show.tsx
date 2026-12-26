import { Link, router } from '@inertiajs/react';
import { useEffect, useRef, useState } from 'react';

import usePollWhile from '@/hooks/usePollWhile';
import AppLayout from '@/layouts/AppLayout';
import type { LinkAction, LinkDraft, LinkPost } from '@/types/links';

interface Props {
    draft: LinkDraft;
    actions: { value: LinkAction; label: string }[];
    max_prompt: number;
}

/** How long the person may pause typing before the prompt is saved. */
const SAVE_AFTER_MS = 1200;

export default function Show({ draft, actions, max_prompt }: Props) {
    usePollWhile(draft.summary_state === 'pending', ['draft']);
    const [prompt, setPrompt] = useState(draft.prompt);
    const [saved, setSaved] = useState(true);
    const timer = useRef<number | undefined>(undefined);
    /** What the field holds now: a save counts only when it saved this. */
    const latest = useRef(draft.prompt);

    // A prompt the Kitchen wrote again (a summary or an action) replaces the field, unless the
    // person is typing.
    useEffect(() => {
        if (saved) {
            latest.current = draft.prompt;
            setPrompt(draft.prompt);
        }
    }, [draft.prompt, saved]);

    const save = (text: string) => {
        if (text.trim() === '') {
            return;
        }
        router.put(
            `/links/${draft.id}`,
            { prompt: text },
            { preserveState: true, preserveScroll: true, onSuccess: () => setSaved(latest.current === text) },
        );
    };

    const edit = (text: string) => {
        latest.current = text;
        setPrompt(text);
        setSaved(false);
        window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => save(text), SAVE_AFTER_MS);
    };

    const pick = (action: LinkAction) => {
        if ((draft.edited || !saved) && !window.confirm('This replaces the prompt you edited. Go on?')) {
            return;
        }
        window.clearTimeout(timer.current);
        setSaved(true);
        router.put(`/links/${draft.id}`, { action }, { preserveScroll: true });
    };

    const [launching, setLaunching] = useState(false);
    const launch = () => {
        setLaunching(true);
        router.post(`/links/${draft.id}/launches`, {}, { onFinish: () => setLaunching(false) });
    };

    const thread = draft.thread;
    const pasted = thread?.posts.find((post) => post.id === thread.pasted);
    const others = thread?.posts.filter((post) => post.id !== thread.pasted) ?? [];
    const article = draft.source === 'web';

    return (
        <AppLayout>
            <p className="text-sm">
                <Link href="/links">All drafts</Link>
            </p>
            <h1>{draft.title ?? draft.page?.title ?? (article ? 'Preview of an article' : 'Preview of an X post')}</h1>
            <p className="text-sm">
                <a href={draft.url} target="_blank" rel="noopener noreferrer nofollow">
                    {article ? draft.url : 'Open the post on X'}
                </a>
            </p>

            {pasted && <Post post={pasted} />}
            {others.length > 0 && (
                <details>
                    <summary>The thread: {others.length} more posts by the author</summary>
                    {others.map((post) => (
                        <Post key={post.id} post={post} />
                    ))}
                </details>
            )}
            {thread?.cut && <p className="text-sm text-muted">{thread.cut}</p>}
            {draft.page && (
                <details>
                    <summary>The article's text</summary>
                    <p className="whitespace-pre-wrap">{draft.page.text}</p>
                    {draft.page.cut && (
                        <p className="text-sm text-muted">The Box gets more of it than is shown here.</p>
                    )}
                </details>
            )}
            {article && !draft.page && (
                <p className="text-sm text-muted">
                    The Kitchen did not read this page. The Box gets the link and fetches it itself.
                </p>
            )}

            <h2>Summary</h2>
            {draft.summary_state === 'pending' && <p className="text-sm text-muted">Writing the summary…</p>}
            {draft.summary_state === 'none' && (
                <p className="text-sm text-muted">{draft.summary_note} The prompt is below.</p>
            )}
            {draft.summary && <p className="whitespace-pre-wrap">{draft.summary}</p>}

            <h2>Repositories</h2>
            {draft.repositories.length === 0 ? (
                <p className="text-sm text-muted">
                    {draft.summary_state === 'pending' ? 'Asking GitHub…' : 'No public repository was confirmed.'}
                </p>
            ) : (
                <ul>
                    {draft.repositories.map((name) => (
                        <li key={name}>
                            <code>{name}</code>
                        </li>
                    ))}
                </ul>
            )}

            <h2>Prompt</h2>
            <div className="mb-2 flex flex-wrap gap-2" role="group" aria-label="What the Box does">
                {actions.map(({ value, label }) => (
                    <button
                        key={value}
                        type="button"
                        aria-pressed={draft.action === value && !draft.edited}
                        onClick={() => pick(value)}
                    >
                        {label}
                    </button>
                ))}
            </div>
            <label htmlFor="link-prompt" className="sr-only">
                The Box's first message
            </label>
            <textarea
                id="link-prompt"
                className="h-48 w-full rounded-lg border px-3 py-2 font-mono text-sm"
                value={prompt}
                maxLength={max_prompt}
                onChange={(event) => edit(event.target.value)}
                onBlur={() => !saved && save(prompt)}
            />
            <p className="text-sm text-muted">
                {saved ? 'Saved.' : 'Saving…'} The source goes to the Box as untrusted material, apart from this prompt.
                The Box holds no GitHub token.
            </p>
            <div className="mt-4 flex gap-3">
                <button type="button" onClick={launch} disabled={!saved || launching || prompt.trim() === ''}>
                    Launch
                </button>
                <button type="button" onClick={() => router.delete(`/links/${draft.id}`)}>
                    Delete this draft
                </button>
            </div>
        </AppLayout>
    );
}

function Post({ post }: { post: LinkPost }) {
    return (
        <article className="my-3 rounded-lg border px-4 py-3">
            <p className="text-sm text-muted">
                {post.author_name} @{post.author_username}
                {post.created_at && <> · {post.created_at}</>}
            </p>
            <p className="whitespace-pre-wrap">{post.text}</p>
            {post.article && (
                <details className="my-2">
                    <summary>X Article: {post.article.title ?? 'untitled'}</summary>
                    <p className="whitespace-pre-wrap">{post.article.text}</p>
                    {post.article.preview && (
                        <p className="text-sm text-muted">X gave only the start of the Article.</p>
                    )}
                    {post.article.cut && (
                        <p className="text-sm text-muted">The Box gets more of it than is shown here.</p>
                    )}
                </details>
            )}
            {post.links.length > 0 && (
                <ul className="text-sm">
                    {post.links.map((link) => (
                        <li key={link}>
                            {/^https?:\/\//i.test(link) ? (
                                <a href={link} target="_blank" rel="noopener noreferrer nofollow">
                                    {link}
                                </a>
                            ) : (
                                <code>{link}</code>
                            )}
                        </li>
                    ))}
                </ul>
            )}
        </article>
    );
}
