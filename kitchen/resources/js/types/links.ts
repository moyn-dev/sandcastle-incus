/** A Link preview's draft (#613). Every text in `thread`, `title` and `summary` is a stranger's or a model's: render it as text. */
export interface LinkPost {
    id: string;
    author_name: string;
    author_username: string;
    created_at: string | null;
    text: string;
    /** `http` and `https` links only. */
    links: string[];
}

export interface LinkThread {
    pasted: string;
    posts: LinkPost[];
    cut: string | null;
}

export type LinkAction = 'explain' | 'try_it' | 'rebuild';

export interface LinkDraft {
    id: number;
    url: string;
    thread: LinkThread;
    summary_state: 'pending' | 'done' | 'none';
    summary_note: string | null;
    title: string | null;
    summary: string | null;
    repositories: string[];
    action: LinkAction;
    prompt: string;
    edited: boolean;
}

export interface ListedDraft {
    id: number;
    url: string;
    title: string | null;
    updated_at: string;
}
