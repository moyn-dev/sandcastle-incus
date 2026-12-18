
## This Box is read-only

This Box can read OWNER/REPO but cannot push to it: GitHub refuses its token a push there. To get a change out,
commit it on a branch, then:

1. Try a fork you can write to. This works only if GitHub lets this Box's token create the fork and push to it, so
   try it and fall back to step 2 when a command is refused:
   `gh repo fork --remote --remote-name fork`, then `git push fork HEAD`, then
   `gh pr create --repo OWNER/REPO --head <fork owner>:<branch>`.
2. Hand the change to the person as a patch that they apply where they can push: `git format-patch origin/HEAD..`
   writes a file per commit, and `git bundle create change.bundle origin/HEAD..HEAD` writes one file for the branch.
   Tell them the files' paths.

A push to OWNER/REPO itself is refused every time: do not retry it.
