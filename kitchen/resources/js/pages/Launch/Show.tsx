import { Form, Link } from '@inertiajs/react';

import JobStateTag from '@/components/JobStateTag';
import AppLayout from '@/layouts/AppLayout';
import type { JobSummary, Target } from '@/types/boxes';

interface Props {
    target: Target;
    title: string | null;
    branch: string;
    /** Why this target cannot be launched, when it cannot. */
    refusal: string | null;
    /** The Box this person already has for the target. */
    box: { machine: string; job: JobSummary | null } | null;
}

export default function Show({ target, title, branch, refusal, box }: Props) {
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
                                    <button type="submit" disabled={processing} className="primary">
                                        {box ? 'Launch again' : 'Launch'}
                                    </button>
                                </>
                            )}
                        </Form>
                    )}
                </>
            )}
            <p>
                <Link href="/">Back to your Boxes</Link>
            </p>
        </AppLayout>
    );
}
