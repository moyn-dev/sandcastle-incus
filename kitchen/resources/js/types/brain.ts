/** A deleted Box's page in the brain. The archive page has none while the brain is not configured. */
export interface BrainPage {
    state: 'pending' | 'written' | 'failed';
    /** The page's slug, once written. */
    slug: string | null;
    /** Where a person reads the page, once written and when the operator said where pages are read. */
    url: string | null;
    /** Why the last attempt wrote no page. */
    error: string | null;
    /** Attempts made so far. */
    tries: number;
}
