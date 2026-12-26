/** A Link preview's draft (#613). Every text in `thread`, `title` and `summary` is a stranger's or a model's: render it as text. */
export interface LinkPost {
    id: string;
    author_name: string;
    author_username: string;
    created_at: string | null;
    text: string;
    /** `http` and `https` links only. */
    links: string[];
    /** The X Article the post carries: the start of its text, as of an article's page. */
    article?: LinkXArticle | null;
}

export interface LinkXArticle {
    title: string | null;
    text: string;
    /** X gave only the Article's preview. */
    preview: boolean;
    /** The Box gets more of the text than is shown. */
    cut: boolean;
}

export interface LinkThread {
    pasted: string;
    posts: LinkPost[];
    cut: string | null;
}

export type LinkAction = 'explain' | 'try_it' | 'rebuild';

/** An article as the page shows it: the start of the text the Kitchen read. */
export interface LinkPage {
    title: string | null;
    text: string;
    cut: boolean;
}

export interface LinkDraft {
    id: number;
    url: string;
    source: 'x' | 'web';
    /** An X post's thread, else `null`. */
    thread: LinkThread | null;
    /** An article's text, `null` for an X post and for a page that was not read. */
    page: LinkPage | null;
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
