
Hand the change to the person as a patch that they apply where they can push: `git format-patch origin/HEAD..` writes
a file per commit, and `git bundle create change.bundle origin/HEAD..HEAD` writes one file for the branch. Tell them
the files' paths.
