import { Form, Link } from '@inertiajs/react';

import AppLayout from '@/layouts/AppLayout';
import type { AskedSecret, KitchenSetupFile, OtherSecret, SecretValue } from '@/types/secrets';

interface Props {
    repository: { label: string; path: string; github_url: string };
    /** The repository's kitchen-setup.toml on its default branch. */
    file: KitchenSetupFile;
    asked: AskedSecret[];
    others: OtherSecret[];
    /** Values from before the Kitchen stored GitHub's repository id are kept under this name, with no repository. */
    waiting: boolean;
}

function SetValue({ path, name, value }: { path: string; name: string; value: SecretValue | null }) {
    return (
        <Form action={path} method="post" resetOnSuccess className="flex flex-wrap items-center gap-2">
            {({ errors, processing }) => (
                <>
                    <input type="hidden" name="name" value={name} />
                    <input
                        type="password"
                        name="value"
                        autoComplete="off"
                        aria-label={`Value of ${name}`}
                        placeholder={value ? 'A new value' : 'Value'}
                        className="min-w-0 flex-1"
                    />
                    <button type="submit" disabled={processing}>
                        {value ? 'Replace' : 'Set'}
                    </button>
                    {errors.value && <span role="alert">{errors.value}</span>}
                    {errors.name && <span role="alert">{errors.name}</span>}
                </>
            )}
        </Form>
    );
}

function Remove({ path, name }: { path: string; name: string }) {
    return (
        <Link href={`${path}/${name}`} method="delete" as="button" className="px-3 py-1 text-sm">
            Remove
        </Link>
    );
}

function SetBy({ value }: { value: SecretValue | null }) {
    if (!value) {
        return <span className="text-muted">no value</span>;
    }
    return (
        <span className="text-muted">
            set{value.set_by ? ` by ${value.set_by}` : ''}, {new Date(value.set_at).toLocaleString()}
        </span>
    );
}

export default function Index({ repository, file, asked, others, waiting }: Props) {
    return (
        <AppLayout>
            <h1>Secrets of {repository.label}</h1>
            <p>
                A Box of <a href={repository.github_url}>{repository.label}</a> gets these values at every Launch by a
                person who can write to the repository, in <code>~/.kitchen-setup/env</code>. The Kitchen keeps them
                encrypted and never shows a value again. A required secret without a value stops a Launch.
            </p>
            <p>
                Admins of the repository set these values. They are not private to admins: a Box holds them in that
                file, and whoever can write to the repository can open a terminal on any of its Boxes. A person who can
                only read the repository can launch a Box, and that Box gets none of these values.
            </p>
            {waiting && (
                <p role="status">
                    Values from before the Kitchen&rsquo;s update are kept under this repository&rsquo;s name and wait
                    for an operator of the Kitchen to place them, so they are not shown here and no Box gets them. Ask
                    the operator, or set the values again.
                </p>
            )}
            {file.state === 'none' && (
                <p className="text-muted">
                    The default branch has no <code>kitchen-setup.toml</code>, so the repository asks for no secrets.
                </p>
            )}
            {file.state === 'invalid' && (
                <p role="alert">
                    The default branch&rsquo;s <code>kitchen-setup.toml</code> is refused: {file.reason}
                </p>
            )}
            {file.state === 'read' && file.left_out && file.left_out.length > 0 && (
                <p role="status">
                    The default branch&rsquo;s <code>kitchen-setup.toml</code> has what this Kitchen does not know, and
                    a Launch leaves it out:{' '}
                    {file.left_out.map((name, at) => (
                        <span key={name}>
                            {at > 0 && ', '}
                            <code>{name}</code>
                        </span>
                    ))}
                </p>
            )}
            {asked.length > 0 && (
                <section>
                    <h2>Asked for by kitchen-setup.toml</h2>
                    <ul className="space-y-4">
                        {asked.map((secret) => (
                            <li key={secret.name}>
                                <p>
                                    <code>{secret.name}</code> {secret.required ? 'required' : 'optional'}:{' '}
                                    {secret.description}
                                </p>
                                <p>
                                    <SetBy value={secret.value} />{' '}
                                    {secret.value && <Remove path={repository.path} name={secret.name} />}
                                </p>
                                <SetValue path={repository.path} name={secret.name} value={secret.value} />
                            </li>
                        ))}
                    </ul>
                </section>
            )}
            {others.length > 0 && (
                <section>
                    <h2>Not asked for on the default branch</h2>
                    <p className="text-muted">
                        A branch may ask for these. A Launch hands a value only to a Box whose kitchen-setup.toml asks
                        for its name.
                    </p>
                    <ul>
                        {others.map((secret) => (
                            <li key={secret.name}>
                                <code>{secret.name}</code> <SetBy value={secret.value} />{' '}
                                <Remove path={repository.path} name={secret.name} />
                            </li>
                        ))}
                    </ul>
                </section>
            )}
            <section>
                <h2>Another name</h2>
                <p className="text-muted">For a secret a branch asks for before it reaches the default branch.</p>
                <Form
                    action={repository.path}
                    method="post"
                    resetOnSuccess
                    className="flex flex-wrap items-center gap-2"
                >
                    {({ errors, processing }) => (
                        <>
                            <input name="name" aria-label="Name" placeholder="NAME" className="w-48" />
                            <input
                                type="password"
                                name="value"
                                autoComplete="off"
                                aria-label="Value"
                                placeholder="Value"
                                className="min-w-0 flex-1"
                            />
                            <button type="submit" disabled={processing}>
                                Set
                            </button>
                            {errors.name && <span role="alert">{errors.name}</span>}
                            {errors.value && <span role="alert">{errors.value}</span>}
                        </>
                    )}
                </Form>
            </section>
            <p>
                <Link href="/">Back to your Boxes</Link>
            </p>
        </AppLayout>
    );
}
