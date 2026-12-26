import { useForm } from '@inertiajs/react';
import { useEffect, useRef } from 'react';

import type { KeepOffer } from '@/types/lists';
import BoxIcon, { iconButton } from './BoxIcon';

interface Props {
    id: string;
    machine: string;
    offer: KeepOffer;
    close: () => void;
}

/**
 * Keep this (ADR-0008, decisions 21 and 22): the person makes an empty private repository on GitHub's page, then
 * names it here, and the Kitchen pushes the Box's committed work to it. A refusal is the field's error, and what the
 * person typed stays; a Keep that starts opens its job page.
 */
export default function KeepSheet({ id, machine, offer, close }: Props) {
    const dialog = useRef<HTMLDialogElement>(null);
    const form = useForm({ repository: '', directory: '' });
    useEffect(() => {
        const element = dialog.current;
        element?.showModal();
        return () => element?.close();
    }, []);
    return (
        <dialog
            ref={dialog}
            aria-labelledby="keep-title"
            onCancel={close}
            onClick={(event) => {
                if (event.target === event.currentTarget) close();
            }}
            className="fixed inset-y-0 right-0 left-auto m-0 h-dvh max-h-none w-full max-w-lg bg-card text-sm text-fg shadow-2xl backdrop:bg-black/40"
        >
            <div className="min-h-full">
                <header className="sticky top-0 z-10 flex items-center justify-between gap-4 border-b border-border bg-card px-6 py-5">
                    <div className="min-w-0">
                        <h2 className="m-0 text-xl" id="keep-title">
                            Keep this
                        </h2>
                        <div className="font-mono text-muted wrap-anywhere">
                            <span className="mr-2 text-accent">{id}</span>
                            {machine}
                        </div>
                    </div>
                    <button aria-label="Close" title="Close" className={iconButton} onClick={close}>
                        <BoxIcon name="x" />
                    </button>
                </header>
                <form
                    className="space-y-4 p-6"
                    onSubmit={(event) => {
                        event.preventDefault();
                        form.post(`/boxes/${machine}/keeps`);
                    }}
                >
                    <p className="m-0">
                        The Kitchen pushes the Box's committed work to an empty private repository of yours. It never
                        makes the repository: make it on GitHub first.
                    </p>
                    <ol className="m-0 space-y-2 pl-5">
                        <li>
                            <a href={offer.new_repository_url} target="_blank" rel="noopener noreferrer">
                                Make a private repository on GitHub
                            </a>
                            . Add no README, licence or .gitignore there: any of them makes the repository not empty,
                            and Keep refuses it.
                        </li>
                        <li>Type its owner/name below.</li>
                    </ol>
                    <label className="block">
                        Repository
                        <input
                            name="repository"
                            required
                            placeholder="owner/name"
                            autoComplete="off"
                            value={form.data.repository}
                            onChange={(event) => form.setData('repository', event.target.value)}
                            aria-invalid={!!form.errors.repository}
                        />
                    </label>
                    {form.errors.repository && (
                        <p role="alert" className="text-bad">
                            {form.errors.repository}
                        </p>
                    )}
                    <label className="block">
                        Directory <span className="text-muted">(optional)</span>
                        <input
                            name="directory"
                            placeholder="a path inside ~/link, such as myproject"
                            autoComplete="off"
                            value={form.data.directory}
                            onChange={(event) => form.setData('directory', event.target.value)}
                            aria-invalid={!!form.errors.directory}
                        />
                    </label>
                    {form.errors.directory && (
                        <p role="alert" className="text-bad">
                            {form.errors.directory}
                        </p>
                    )}
                    <p className="m-0 text-xs text-muted">
                        Without a directory, the Kitchen keeps the one git working tree under ~/link. Files under
                        .github/workflows/ are refused: ask the agent to put the work without them into a new repository
                        with a fresh history, and keep that directory.
                    </p>
                    <button type="submit" disabled={form.processing}>
                        Keep
                    </button>
                </form>
            </div>
        </dialog>
    );
}
