import type { BoxStatus, ListedBox } from '@/types/lists';

/**
 * What a card shows of GitHub (#567): the last answer of `/boxes/{machine}/status` alone, which neither the page's
 * props nor its stream carry. Before the first answer the card has the record's title and issue state, which the
 * webhook keeps current, as the row gives them; a status that withholds GitHub's fields drops those too.
 */
export function githubOf(status: BoxStatus | null, row: Pick<ListedBox, 'title' | 'issue_state'>) {
    return {
        issueState: status ? status.issue_state : row.issue_state,
        title: status?.github_hidden ? status.title : (status?.title ?? row.title),
        pulls: status?.pulls ?? [],
        checkedAt: status?.checked_at ?? null,
        changes: status?.changes ?? null,
    };
}
