
1. Push the branch to FORK_REPO, the launcher's fork of OWNER/REPO, which is this repository's git remote `fork`:
   `git push fork HEAD`.
2. Give the person the link that opens the pull request on OWNER/REPO, with `<branch>` the branch you pushed:
   `https://GITHUB_HOST/OWNER/REPO/compare/BASE_BRANCH...FORK_OWNER:<branch>?expand=1`. `BASE_BRANCH` is the default
   branch of OWNER/REPO; put another of its branches in its place for a change to that one. The person opens the pull
   request there: this Box cannot open one on OWNER/REPO.

When GitHub refuses the push to the fork, fall back to a patch.
