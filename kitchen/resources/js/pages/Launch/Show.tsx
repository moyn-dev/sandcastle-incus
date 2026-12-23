import { Form, Link } from '@inertiajs/react';
import { useState } from 'react';

import JobStateTag from '@/components/JobStateTag';
import AppLayout from '@/layouts/AppLayout';
import type { JobSummary, Target } from '@/types/boxes';

interface Props {
    target: Target;
    title: string | null;
    branch: string;
    /** Why this target cannot be launched, when it cannot. */
    refusal: string | null;
    /** The first Box this person has for the target. */
    box: { machine: string; job: JobSummary | null } | null;
    /** Every Box this person has for the target, the first one first (#547). */
    boxes: { machine: string; branch: string; job: JobSummary | null }[];
    /** The key of this page's "Launch another": a second submit finds the Box the first made. */
    request_id: string | null;
    /** The person's T3 hub (#445), unless this Box is it. */
    hub: { machine: string; auto_link: boolean } | null;
}

/** "Link into my T3 hub": the hub's setting unless the person changes it for this Launch. */
function HubChoice({ hub }: { hub: { machine: string; auto_link: boolean } }) {
    const [link, setLink] = useState(hub.auto_link);
    return (
        <label className="flex items-center gap-2">
            <input type="checkbox" checked={link} onChange={(event) => setLink(event.target.checked)} />
            <input type="hidden" name="link_to_hub" value={link ? 'true' : 'false'} />
            <span>
                Link into my T3 hub <code>{hub.machine}</code>
            </span>
        </label>
    );
}

export default function Show({ target, title, branch, refusal, box, boxes, request_id, hub }: Props) {
    const busy = box?.job && (box.job.state === 'queued' || box.job.state === 'running');

    return (
        <AppLayout>
            <h1>{target.label}</h1>
            {title && <p className="font-semibold">{title}</p>}
            <p>
                <a href={target.github_url}>The {target.noun} on GitHub</a>
            </p>
            {refusal ? (
                <p role="alert">{refusal}</p>
            ) : (
                <>
                    <p>
                        A Box for this {target.noun} holds a checkout on the branch <code>{branch}</code>, the
                        repository&rsquo;s tools, the agent tools and your GitHub access.
                    </p>
                    {box && (
                        <p className="text-muted">
                            Your Box <code>{box.machine}</code> exists. Launching again brings it up to date.
                        </p>
                    )}
                    {boxes.length > 1 && (
                        <ul aria-label="Your Boxes for this target">
                            {boxes.map((each) => (
                                <li key={each.machine}>
                                    <code>{each.machine}</code> on <code>{each.branch}</code>
                                    {each.job && (
                                        <>
                                            {' '}
                                            &middot; <JobStateTag state={each.job.state} />{' '}
                                            <Link href={`/jobs/${each.job.id}`}>{each.job.kind}</Link>
                                        </>
                                    )}
                                </li>
                            ))}
                        </ul>
                    )}
                    {busy && box?.job ? (
                        <p>
                            A {box.job.kind} of this Box is <JobStateTag state={box.job.state} />.{' '}
                            <Link href={`/jobs/${box.job.id}`}>See the job</Link>
                        </p>
                    ) : (
                        <Form action={target.path} method="post">
                            {({ processing }) => (
                                <>
                                    {!box && (
                                        <details>
                                            <summary>Start the Box&rsquo;s agent with your own message</summary>
                                            <p className="text-muted">
                                                The Box starts this thread in place of its default one. Without a
                                                message, an issue&rsquo;s or pull request&rsquo;s Box asks the agent to
                                                read it, and a repository&rsquo;s Box starts no thread.
                                            </p>
                                            <label>
                                                Message
                                                <textarea name="message" rows={5} />
                                            </label>
                                            <label>
                                                Title <span className="text-muted">(optional)</span>
                                                <input name="title" type="text" />
                                            </label>
                                            <label>
                                                Model{' '}
                                                <span className="text-muted">(optional, default claude-opus-5-5)</span>
                                                <input name="model" type="text" placeholder="claude-opus-5-5" />
                                            </label>
                                        </details>
                                    )}
                                    {hub && <HubChoice hub={hub} />}
                                    <button type="submit" disabled={processing} className="primary">
                                        {box ? 'Launch again' : 'Launch'}
                                    </button>
                                </>
                            )}
                        </Form>
                    )}
                </>
            )}
            {!refusal && boxes.length > 0 && (
                <Form action={target.path} method="post">
                    {({ processing }) => (
                        <>
                            <p className="text-muted">
                                Another Box for this {target.noun} has its own Machine
                                {target.noun === 'repository' ? '' : ' and its own branch'}.
                            </p>
                            <input type="hidden" name="another" value="true" />
                            {request_id && <input type="hidden" name="request_id" value={request_id} />}
                            <button type="submit" disabled={processing}>
                                Launch another
                            </button>
                        </>
                    )}
                </Form>
            )}
            <p>
                <Link href="/">Back to your Boxes</Link>
            </p>
        </AppLayout>
    );
}
