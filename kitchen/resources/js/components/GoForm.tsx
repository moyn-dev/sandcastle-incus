import { Form } from '@inertiajs/react';

/** `/go`'s box for a pasted GitHub URL, `owner/repo#12` or a Markdown link: Open shows the launch page. */
export default function GoForm({ value = '' }: { value?: string }) {
    return (
        <Form action="/go" method="get" className="flex flex-wrap gap-2">
            <label htmlFor="go-url" className="sr-only">
                GitHub URL or reference
            </label>
            <input
                id="go-url"
                name="url"
                type="text"
                defaultValue={value}
                placeholder="https://github.com/owner/repo/issues/12 or owner/repo#12"
                className="min-w-0 flex-1 rounded-lg border px-3 py-2"
                autoComplete="off"
                spellCheck={false}
            />
            <button type="submit" className="primary">
                Open
            </button>
        </Form>
    );
}
