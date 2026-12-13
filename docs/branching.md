# Development and releases

Work on `dev` for everyday changes. Start with `git switch dev` and
`git pull --ff-only`, stage specific files, commit, and run `git push`.
For work that may span releases, branch from `dev` and open a PR back to it.

## Release to main

1. Review [everything queued for release](https://github.com/rlwillen0121/identity-eval-harness/compare/main...dev).
   Open a pull request from `dev` into `main`. Additional pushes to `dev`
   will update that PR.
2. Wait for CI and any applicable publication reviews. Use **Create a merge
   commit** to preserve shared history. Keep the `dev` branch.
   A push to `main` triggers the production site build.
3. Before starting more work, bring the release commit back into `dev`.

   ```sh
   git switch dev
   git pull --ff-only
   git fetch origin main
   git merge --ff-only origin/main
   git push
   ```

If the fast-forward fails because development continued or a hotfix landed
on `main`, merge `origin/main` into `dev`, resolve any conflicts, test, and push.
